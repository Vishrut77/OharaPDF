use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Name, ObjRef, Object, ObjectIdentifier};
use hayro::hayro_syntax::xref::XRef;
use hayro::hayro_syntax::{LoadPdfError, Pdf, PdfData, PdfVersion};
use winit::event_loop::EventLoopProxy;

use crate::AppEvent;
use crate::hayro_backend::HayroDocument;
use crate::pdf_serialize::{
    self, RefMapper, fresh_file_id, obj_id_from_ref, write_maybe_ref, write_name, write_pdf_header,
    write_standalone_xref,
};
use crate::pdfwrite;

/// Statistics reported after extracting pages into a new PDF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtractStats {
    pub page_count: usize,
    pub object_count: usize,
    pub byte_len: u64,
}

#[derive(Clone)]
pub enum InheritedVal<'a> {
    Ref(ObjRef),
    Direct(Object<'a>),
}

impl<'a> InheritedVal<'a> {
    fn from_maybe(v: MaybeRef<Object<'a>>) -> Self {
        match v {
            MaybeRef::Ref(r) => Self::Ref(r),
            MaybeRef::NotRef(o) => Self::Direct(o),
        }
    }

    fn as_maybe(&self) -> MaybeRef<Object<'a>> {
        match self {
            Self::Ref(r) => MaybeRef::Ref(*r),
            Self::Direct(o) => MaybeRef::NotRef(o.clone()),
        }
    }
}

#[derive(Clone, Default)]
pub struct InheritedAttrs<'a> {
    pub resources: Option<InheritedVal<'a>>,
    pub media_box: Option<InheritedVal<'a>>,
    pub crop_box: Option<InheritedVal<'a>>,
    pub rotate: Option<InheritedVal<'a>>,
    pub user_unit: Option<InheritedVal<'a>>,
}

impl<'a> InheritedAttrs<'a> {
    fn merged_from(&self, dict: &Dict<'a>) -> Self {
        let pick = |key: &[u8], fallback: &Option<InheritedVal<'a>>| {
            dict.get_raw::<Object<'a>>(key)
                .map(InheritedVal::from_maybe)
                .or_else(|| fallback.clone())
        };
        Self {
            resources: pick(b"Resources", &self.resources),
            media_box: pick(b"MediaBox", &self.media_box),
            crop_box: pick(b"CropBox", &self.crop_box),
            rotate: pick(b"Rotate", &self.rotate),
            user_unit: pick(b"UserUnit", &self.user_unit),
        }
    }
}

/// One source `/Page` dict together with attributes inherited from `/Pages` ancestors.
pub struct SourcePage<'a> {
    pub dict: Dict<'a>,
    pub inherited: InheritedAttrs<'a>,
}

struct ExtractState<'a> {
    xref: &'a XRef,
    remap: HashMap<ObjectIdentifier, u32>,
    pending: VecDeque<(ObjectIdentifier, u32)>,
    next_id: u32,
    offsets: Vec<(u32, usize)>,
    written: usize,
}

struct KeptAnnot<'a> {
    new_id: u32,
    dict: Dict<'a>,
}

/// Parse 1-based page ranges like `"1-3, 7, 10-12"` into 0-based page indices preserving order & repeats.
pub fn parse_page_range(input: &str, total_pages: usize) -> Result<Vec<usize>, String> {
    if total_pages == 0 {
        return Err("Document has no pages.".to_string());
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Enter page numbers (for example 1-3, 7).".to_string());
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        append_range_part(part.trim(), total_pages, &mut out)?;
    }
    if out.is_empty() {
        return Err("Enter page numbers (for example 1-3, 7).".to_string());
    }
    Ok(out)
}

fn append_range_part(part: &str, total: usize, out: &mut Vec<usize>) -> Result<(), String> {
    if part.is_empty() {
        return Err("Empty entry in page range.".to_string());
    }
    if let Some((a_s, b_s)) = part.split_once('-') {
        if b_s.contains('-') {
            return Err(format!("Invalid page range '{part}'."));
        }
        let a = parse_page_num(a_s.trim(), total)?;
        let b = parse_page_num(b_s.trim(), total)?;
        if a > b {
            return Err(format!("Start page exceeds end page in '{part}'."));
        }
        for p in a..=b {
            out.push(p - 1);
        }
        return Ok(());
    }
    out.push(parse_page_num(part, total)? - 1);
    Ok(())
}

fn parse_page_num(tok: &str, total: usize) -> Result<usize, String> {
    if tok.is_empty() || !tok.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("Invalid page number '{tok}'."));
    }
    let n: usize = tok.parse().map_err(|_| format!("Invalid page number '{tok}'."))?;
    if n == 0 || n > total {
        return Err(format!("Page {n} is out of range (1..={total})."));
    }
    Ok(n)
}

/// Build default save path `<stem> - pages <range>.pdf` in `src_path`'s directory.
pub fn default_extract_path(src_path: &Path, range_text: &str) -> PathBuf {
    let dir = src_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let stem = src_path.file_stem().and_then(|s| s.to_str()).unwrap_or("document");
    let clean_range: String = range_text
        .trim()
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            _ => c,
        })
        .collect();
    let suffix = clean_range.trim_matches(['.', ' ']);
    let name = if suffix.is_empty() {
        format!("{stem} - extracted.pdf")
    } else {
        format!("{stem} - pages {suffix}.pdf")
    };
    dir.join(name)
}

/// Walk the `/Pages` tree from catalog, resolving inherited attributes for every page.
pub fn collect_source_pages<'a>(pdf: &'a Pdf) -> Result<Vec<SourcePage<'a>>, String> {
    let xref = pdf.xref();
    let catalog = xref
        .get::<Dict<'_>>(xref.root_id())
        .ok_or_else(|| "PDF catalog dictionary is missing.".to_string())?;
    let pages_root = catalog
        .get::<Dict<'_>>(b"Pages")
        .ok_or_else(|| "PDF /Pages tree is missing.".to_string())?;
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    walk_pages_node(&pages_root, InheritedAttrs::default(), &mut visited, &mut out, 0)?;
    crate::safe_alloc::check_page_count(out.len())?;
    Ok(out)
}

fn walk_pages_node<'a>(
    node: &Dict<'a>,
    parent_attrs: InheritedAttrs<'a>,
    visited: &mut HashSet<ObjectIdentifier>,
    out: &mut Vec<SourcePage<'a>>,
    depth: usize,
) -> Result<(), String> {
    if depth > crate::safe_alloc::MAX_RECURSION_DEPTH {
        return Err("PDF /Pages tree exceeds maximum depth.".to_string());
    }
    if out.len() > crate::safe_alloc::MAX_PAGE_COUNT {
        return Err(format!("Document has more than {} pages.", crate::safe_alloc::MAX_PAGE_COUNT));
    }
    if let Some(oid) = node.obj_id() {
        if !visited.insert(oid) {
            return Ok(());
        }
    }
    if let Some(kids) = node.get::<Array<'_>>(b"Kids") {
        let attrs = parent_attrs.merged_from(node);
        for kid in kids.iter::<Dict<'_>>() {
            walk_pages_node(&kid, attrs.clone(), visited, out, depth + 1)?;
        }
    } else {
        out.push(SourcePage { dict: node.clone(), inherited: parent_attrs });
    }
    Ok(())
}

/// Extract `pages_zero_based` from raw PDF `data` into `tmp_path`, verify with `hayro`, then report stats.
pub fn extract_and_verify(
    data: PdfData,
    pages_zero_based: &[usize],
    include_annots: bool,
    tmp_path: &Path,
    final_path_hint: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<ExtractStats, String> {
    let stats = extract_pdf_to_path(
        data,
        pages_zero_based,
        include_annots,
        tmp_path,
        final_path_hint,
        cancel,
        on_progress,
    )?;
    if let Err(err) = verify_extracted_pdf(tmp_path, pages_zero_based.len(), cancel) {
        let _ = fs::remove_file(tmp_path);
        return Err(err);
    }
    Ok(stats)
}

/// Stream-write extracted pages and reachable objects from `data` to `out_path`.
pub fn extract_pdf_to_path(
    data: PdfData,
    pages_zero_based: &[usize],
    include_annots: bool,
    out_path: &Path,
    seed_path: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(usize, usize),
) -> Result<ExtractStats, String> {
    if pages_zero_based.is_empty() {
        return Err("No pages selected to extract.".to_string());
    }
    let raw_bytes = data.as_ref();
    let info_oid = match pdfwrite::parse_trailer_info(raw_bytes) {
        Ok(trailer) => trailer.info.and_then(parse_obj_ref_bytes),
        Err(err) if err.contains("Encrypted") => {
            return Err("Encrypted PDF files cannot be extracted.".to_string());
        }
        Err(_) => None,
    };
    let pdf = Pdf::new(data).map_err(|e| match e {
        LoadPdfError::Decryption(_) => "Encrypted PDF files cannot be extracted.".to_string(),
        LoadPdfError::Invalid => "Source file is not a valid PDF.".to_string(),
    })?;
    let source_pages = collect_source_pages(&pdf)?;
    validate_page_indices(pages_zero_based, source_pages.len())?;

    let file = File::create(out_path).map_err(|e| format!("Cannot create temporary file: {e}"))?;
    let mut writer = BufWriter::new(file);
    let res = write_extracted_stream(
        &pdf,
        &source_pages,
        pages_zero_based,
        include_annots,
        info_oid,
        seed_path,
        cancel,
        on_progress,
        &mut writer,
    );
    match res {
        Ok(stats) => {
            writer.flush().map_err(|e| format!("Flush failed: {e}"))?;
            let f = writer.into_inner().map_err(|e| format!("Flush failed: {e}"))?;
            f.sync_all().map_err(|e| format!("Disk sync failed: {e}"))?;
            let byte_len = fs::metadata(out_path).map_or(stats.byte_len, |m| m.len());
            Ok(ExtractStats { byte_len, ..stats })
        }
        Err(err) => {
            drop(writer);
            let _ = fs::remove_file(out_path);
            Err(err)
        }
    }
}

fn validate_page_indices(pages: &[usize], total: usize) -> Result<(), String> {
    for &p in pages {
        if p >= total {
            return Err(format!("Page {} is out of range (1..={total}).", p + 1));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_extracted_stream(
    pdf: &Pdf,
    source_pages: &[SourcePage<'_>],
    pages: &[usize],
    include_annots: bool,
    info_oid: Option<ObjectIdentifier>,
    seed_path: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(usize, usize),
    out: &mut dyn Write,
) -> Result<ExtractStats, String> {
    let mut state = ExtractState {
        xref: pdf.xref(),
        remap: HashMap::new(),
        pending: VecDeque::new(),
        next_id: 3 + pages.len() as u32,
        offsets: Vec::with_capacity(64 + pages.len() * 2),
        written: write_pdf_header(out, version_str(pdf.version()))?,
    };
    let page_ids: Vec<u32> = (0..pages.len()).map(|i| 3 + i as u32).collect();
    write_catalog_and_pages(out, &mut state, &page_ids)?;
    let info_new_id = info_oid.and_then(|oid| state.intern_oid(oid));

    for (occ, &src_idx) in pages.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Extraction cancelled.".to_string());
        }
        on_progress(occ + 1, pages.len());
        write_page_occurrence(out, &mut state, &source_pages[src_idx], page_ids[occ], include_annots)?;
    }
    drain_shared_queue(out, &mut state, cancel)?;

    let xref_off = state.written;
    let file_id = fresh_file_id(seed_path.to_string_lossy().as_bytes());
    write_standalone_xref(out, xref_off, &state.offsets, 1, info_new_id, &file_id)?;
    Ok(ExtractStats {
        page_count: pages.len(),
        object_count: state.offsets.len(),
        byte_len: xref_off as u64,
    })
}

fn write_catalog_and_pages(out: &mut dyn Write, state: &mut ExtractState<'_>, page_ids: &[u32]) -> Result<(), String> {
    let cat = b"1 0 obj\n<</Type /Catalog/Pages 2 0 R>>\nendobj\n";
    state.record_raw(out, 1, cat)?;

    let mut pages_obj = Vec::with_capacity(64 + page_ids.len() * 8);
    pages_obj.extend_from_slice(b"2 0 obj\n<</Type /Pages/Kids [");
    for (i, &id) in page_ids.iter().enumerate() {
        if i > 0 {
            pages_obj.push(b' ');
        }
        let _ = write!(pages_obj, "{id} 0 R");
    }
    let _ = write!(pages_obj, "]/Count {}>>\nendobj\n", page_ids.len());
    state.record_raw(out, 2, &pages_obj)
}

fn write_page_occurrence(
    out: &mut dyn Write,
    state: &mut ExtractState<'_>,
    src: &SourcePage<'_>,
    page_new_id: u32,
    include_annots: bool,
) -> Result<(), String> {
    let (annots, annot_remap) = if include_annots {
        collect_page_annots(state.xref, &src.dict, &mut state.next_id)
    } else {
        (Vec::new(), HashMap::new())
    };
    let mut buf = Vec::with_capacity(512);
    let _ = write!(buf, "{page_new_id} 0 obj\n<</Type /Page/Parent 2 0 R");
    let mut mapper = |r: ObjRef| state.intern_ref(r);
    for (key, val) in src.dict.entries() {
        if is_skipped_page_key(key.as_ref()) {
            continue;
        }
        write_name(&mut buf, key.as_ref())?;
        buf.push(b' ');
        write_maybe_ref(&mut buf, &val, &mut mapper)?;
    }
    write_missing_inherited(&mut buf, &src.dict, &src.inherited, &mut mapper)?;
    if !annots.is_empty() {
        buf.extend_from_slice(b"/Annots [");
        for (i, a) in annots.iter().enumerate() {
            if i > 0 {
                buf.push(b' ');
            }
            let _ = write!(buf, "{} 0 R", a.new_id);
        }
        buf.push(b']');
    }
    buf.extend_from_slice(b">>\nendobj\n");
    state.record_raw(out, page_new_id, &buf)?;

    for annot in annots {
        write_annot_object(out, state, &annot, &annot_remap)?;
    }
    Ok(())
}

fn write_missing_inherited(
    buf: &mut Vec<u8>,
    dict: &Dict<'_>,
    inh: &InheritedAttrs<'_>,
    mapper: RefMapper<'_>,
) -> Result<(), String> {
    let pairs: [(&[u8], &Option<InheritedVal<'_>>); 5] = [
        (b"Resources", &inh.resources),
        (b"MediaBox", &inh.media_box),
        (b"CropBox", &inh.crop_box),
        (b"Rotate", &inh.rotate),
        (b"UserUnit", &inh.user_unit),
    ];
    for (key, val_opt) in pairs {
        if !dict.contains_key(key) {
            if let Some(val) = val_opt {
                write_name(buf, key)?;
                buf.push(b' ');
                write_maybe_ref(buf, &val.as_maybe(), mapper)?;
            }
        }
    }
    Ok(())
}

fn write_annot_object(
    out: &mut dyn Write,
    state: &mut ExtractState<'_>,
    annot: &KeptAnnot<'_>,
    annot_remap: &HashMap<ObjectIdentifier, u32>,
) -> Result<(), String> {
    let mut buf = Vec::with_capacity(256);
    let _ = write!(buf, "{} 0 obj\n<<", annot.new_id);
    let mut mapper = |r: ObjRef| state.intern_ref(r);
    for (key, val) in annot.dict.entries() {
        let kb = key.as_ref();
        if matches!(kb, b"P" | b"StructParent" | b"AA") {
            continue;
        }
        if matches!(kb, b"Parent" | b"Popup" | b"IRT") {
            if let Some(target_id) = val.as_obj_ref().and_then(|r| annot_remap.get(&obj_id_from_ref(r))) {
                write_name(&mut buf, kb)?;
                let _ = write!(buf, " {target_id} 0 R");
            }
            continue;
        }
        if kb == b"A" && is_js_action(&annot.dict) {
            continue;
        }
        write_name(&mut buf, kb)?;
        buf.push(b' ');
        write_maybe_ref(&mut buf, &val, &mut mapper)?;
    }
    buf.extend_from_slice(b">>\nendobj\n");
    state.record_raw(out, annot.new_id, &buf)
}

fn drain_shared_queue(out: &mut dyn Write, state: &mut ExtractState<'_>, cancel: &AtomicBool) -> Result<(), String> {
    while let Some((old_id, new_id)) = state.pending.pop_front() {
        if cancel.load(Ordering::Acquire) {
            return Err("Extraction cancelled.".to_string());
        }
        let off = state.written;
        let obj = state.xref.get::<Object<'_>>(old_id);
        let n = match obj {
            Some(ref o) => {
                let mut mapper = |r: ObjRef| state.intern_ref(r);
                pdf_serialize::write_indirect_object(out, new_id, o, &mut mapper)?
            }
            None => {
                let null_obj = format!("{new_id} 0 obj\nnull\nendobj\n");
                out.write_all(null_obj.as_bytes()).map_err(|e| format!("Write failed: {e}"))?;
                null_obj.len()
            }
        };
        state.offsets.push((new_id, off));
        state.written += n;
    }
    Ok(())
}

impl<'a> ExtractState<'a> {
    fn record_raw(&mut self, out: &mut dyn Write, obj_id: u32, bytes: &[u8]) -> Result<(), String> {
        let off = self.written;
        out.write_all(bytes).map_err(|e| format!("Failed writing PDF output: {e}"))?;
        self.offsets.push((obj_id, off));
        self.written += bytes.len();
        Ok(())
    }

    fn intern_ref(&mut self, r: ObjRef) -> Option<(u32, u16)> {
        self.intern_oid(obj_id_from_ref(r)).map(|id| (id, 0))
    }

    fn intern_oid(&mut self, oid: ObjectIdentifier) -> Option<u32> {
        if let Some(&id) = self.remap.get(&oid) {
            return Some(id);
        }
        if is_forbidden_shared(self.xref, oid) {
            return None;
        }
        let new_id = self.next_id;
        self.next_id += 1;
        self.remap.insert(oid, new_id);
        self.pending.push_back((oid, new_id));
        Some(new_id)
    }
}

fn is_forbidden_shared(xref: &XRef, oid: ObjectIdentifier) -> bool {
    let Some(obj) = xref.get::<Object<'_>>(oid) else { return true };
    if let Object::Dict(d) = obj {
        if let Some(ty) = d.get::<Name<'_>>(b"Type") {
            return matches!(
                ty.as_ref(),
                b"Page" | b"Pages" | b"Catalog" | b"StructTreeRoot" | b"Outlines"
            );
        }
    }
    false
}

fn collect_page_annots<'a>(
    xref: &'a XRef,
    page_dict: &Dict<'a>,
    next_id: &mut u32,
) -> (Vec<KeptAnnot<'a>>, HashMap<ObjectIdentifier, u32>) {
    let Some(arr) = page_dict.get::<Array<'_>>(b"Annots") else {
        return (Vec::new(), HashMap::new());
    };
    let mut kept = Vec::new();
    let mut map = HashMap::new();
    for item in arr.raw_iter() {
        let Some(dict) = resolve_annot_dict(xref, item) else { continue };
        let subtype = dict.get::<Name<'_>>(b"Subtype");
        match subtype.as_deref() {
            Some(b"Popup") => collect_popup_pair(xref, dict, next_id, &mut kept, &mut map),
            Some(s) if should_keep_annot(s, &dict) => {
                push_annot_unique(dict.clone(), next_id, &mut kept, &mut map);
                if let Some(pref) = dict.get_ref(b"Popup") {
                    if let Some(pdict) = xref.get::<Dict<'_>>(pref.into()) {
                        push_annot_unique(pdict, next_id, &mut kept, &mut map);
                    }
                }
            }
            _ => {}
        }
    }
    (kept, map)
}

fn collect_popup_pair<'a>(
    xref: &'a XRef,
    popup_dict: Dict<'a>,
    next_id: &mut u32,
    kept: &mut Vec<KeptAnnot<'a>>,
    map: &mut HashMap<ObjectIdentifier, u32>,
) {
    let Some(parent_ref) = popup_dict.get_ref(b"Parent") else { return };
    let Some(parent_dict) = xref.get::<Dict<'_>>(parent_ref.into()) else { return };
    let Some(sub) = parent_dict.get::<Name<'_>>(b"Subtype") else { return };
    if !should_keep_annot(sub.as_ref(), &parent_dict) {
        return;
    }
    push_annot_unique(popup_dict, next_id, kept, map);
    push_annot_unique(parent_dict, next_id, kept, map);
}

fn push_annot_unique<'a>(
    dict: Dict<'a>,
    next_id: &mut u32,
    kept: &mut Vec<KeptAnnot<'a>>,
    map: &mut HashMap<ObjectIdentifier, u32>,
) {
    if let Some(oid) = dict.obj_id() {
        if map.contains_key(&oid) {
            return;
        }
        let id = *next_id;
        *next_id += 1;
        map.insert(oid, id);
        kept.push(KeptAnnot { new_id: id, dict });
    } else {
        let id = *next_id;
        *next_id += 1;
        kept.push(KeptAnnot { new_id: id, dict });
    }
}

fn resolve_annot_dict<'a>(xref: &'a XRef, item: MaybeRef<Object<'a>>) -> Option<Dict<'a>> {
    match item {
        MaybeRef::Ref(r) => xref.get::<Dict<'_>>(r.into()),
        MaybeRef::NotRef(Object::Dict(d)) => Some(d),
        MaybeRef::NotRef(_) => None,
    }
}

fn should_keep_annot(subtype: &[u8], dict: &Dict<'_>) -> bool {
    match subtype {
        b"Widget" | b"Popup" => false,
        b"Link" => is_uri_link(dict),
        _ => true,
    }
}

fn is_uri_link(dict: &Dict<'_>) -> bool {
    let Some(action) = dict.get::<Dict<'_>>(b"A") else { return false };
    action.get::<Name<'_>>(b"S").as_deref() == Some(b"URI")
}

fn is_js_action(dict: &Dict<'_>) -> bool {
    let Some(action) = dict.get::<Dict<'_>>(b"A") else { return false };
    action.get::<Name<'_>>(b"S").as_deref() == Some(b"JavaScript")
}

fn is_skipped_page_key(key: &[u8]) -> bool {
    matches!(key, b"Type" | b"Parent" | b"StructParents" | b"B" | b"Annots" | b"AA")
}

fn parse_obj_ref_bytes(raw: &[u8]) -> Option<ObjectIdentifier> {
    let s = std::str::from_utf8(raw).ok()?;
    let mut parts = s.split_whitespace();
    let num: u32 = parts.next()?.parse().ok()?;
    let gen_num: i32 = parts.next()?.parse().ok()?;
    if parts.next()? != "R" {
        return None;
    }
    Some(ObjectIdentifier::new(num, gen_num))
}

fn version_str(v: PdfVersion) -> &'static str {
    match v {
        PdfVersion::Pdf10 => "1.0",
        PdfVersion::Pdf11 => "1.1",
        PdfVersion::Pdf12 => "1.2",
        PdfVersion::Pdf13 => "1.3",
        PdfVersion::Pdf14 => "1.4",
        PdfVersion::Pdf15 => "1.5",
        PdfVersion::Pdf16 => "1.6",
        PdfVersion::Pdf17 => "1.7",
        PdfVersion::Pdf20 => "2.0",
    }
}

/// Event sent from the background extraction thread to the UI event loop.
pub enum ExtractEvent {
    Progress { job_id: u64, page: usize, total: usize },
    Finished {
        job_id: u64,
        tmp_path: PathBuf,
        dest_path: PathBuf,
        open_after: bool,
        cancelled: bool,
        error: Option<String>,
    },
}

/// Active background extraction handle held by `ViewerApp`.
pub struct ActiveExtractJob {
    pub job_id: u64,
    pub cancel: Arc<AtomicBool>,
    pub page: usize,
    pub total: usize,
}

/// Check quickly whether raw PDF bytes indicate trailer encryption.
pub fn check_not_encrypted(data: &[u8]) -> Result<(), String> {
    if let Err(err) = pdfwrite::parse_trailer_info(data) {
        if err.contains("Encrypted") {
            return Err("Encrypted PDF files cannot be extracted.".to_string());
        }
    }
    Ok(())
}

/// Run extraction + hayro verification on a background thread, reporting progress via `proxy`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_extract_job(
    job_id: u64,
    data: PdfData,
    pages: Vec<usize>,
    include_marks: bool,
    open_after: bool,
    tmp_path: PathBuf,
    dest_path: PathBuf,
    cancel: Arc<AtomicBool>,
    proxy: EventLoopProxy<AppEvent>,
) {
    std::thread::spawn(move || {
        let mut progress = |page: usize, total: usize| {
            let _ = proxy.send_event(AppEvent::Extract(ExtractEvent::Progress { job_id, page, total }));
        };
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            extract_and_verify(data, &pages, include_marks, &tmp_path, &dest_path, &cancel, &mut progress)
        }))
        .unwrap_or_else(|payload| Err(crate::hayro_backend::panic_message(payload)));
        let cancelled = cancel.load(Ordering::Acquire);
        let error = match res {
            Ok(_) if !cancelled => None,
            Ok(_) => {
                let _ = fs::remove_file(&tmp_path);
                None
            }
            Err(_) if cancelled => None,
            Err(err) => Some(err),
        };
        let _ = proxy.send_event(AppEvent::Extract(ExtractEvent::Finished {
            job_id,
            tmp_path,
            dest_path,
            open_after,
            cancelled,
            error,
        }));
    });
}

/// Reopen `path` with hayro, verify page count matches, and render every page without error.
pub fn verify_extracted_pdf(path: &Path, expected_pages: usize, cancel: &AtomicBool) -> Result<(), String> {
    use crate::document::Document;
    let doc = HayroDocument::open(path)?;
    if doc.page_count() != expected_pages {
        return Err(format!("Extracted PDF page count mismatch ({} vs {expected_pages}).", doc.page_count()));
    }
    for p in 0..expected_pages {
        if cancel.load(Ordering::Acquire) {
            return Err("Extraction cancelled.".to_string());
        }
        doc.render_page(p, 1.0, 0)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn build_synthetic_pdf(encrypt: bool) -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offs = Vec::new();
        let mut push_obj = |id: u32, body: &[u8]| {
            offs.push((id, pdf.len()));
            pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        };
        push_obj(1, b"<</Type /Catalog/Pages 2 0 R/Outlines 12 0 R>>");
        push_obj(2, b"<</Type /Pages/MediaBox [0 0 400 600]/Rotate 90/UserUnit 2.0/Resources 3 0 R/Kids [4 0 R 5 0 R]/Count 2>>");
        push_obj(3, b"<</Font <</F1 <</Type /Font/Subtype /Type1/BaseFont /Helvetica>>>>>>");
        push_obj(4, b"<</Type /Page/Parent 2 0 R/Contents 6 0 R/Annots [7 0 R 8 0 R 9 0 R 10 0 R]/StructParents 0>>");
        push_obj(5, b"<</Type /Page/Parent 2 0 R/Contents 6 0 R/Rotate 0>>");
        let stream_body = b"BT /F1 12 Tf 20 20 Td (Hello) Tj ET";
        push_obj(6, &format!("<</Length {}>>\nstream\n{}\nendstream", stream_body.len(), std::str::from_utf8(stream_body).unwrap()).into_bytes());
        push_obj(7, b"<</Type /Annot/Subtype /Text/Rect [10 10 30 30]/Contents (Note)/P 4 0 R/Popup 11 0 R>>");
        push_obj(8, b"<</Type /Annot/Subtype /Link/Rect [10 40 50 60]/Dest [5 0 R /XYZ 0 600 0]>>");
        push_obj(9, b"<</Type /Annot/Subtype /Link/Rect [10 70 50 90]/A <</S /URI/URI (https://example.com)>>>>");
        push_obj(10, b"<</Type /Annot/Subtype /Widget/FT /Tx/Rect [10 100 80 120]>>");
        push_obj(11, b"<</Type /Annot/Subtype /Popup/Rect [40 10 140 80]/Parent 7 0 R>>");
        push_obj(12, b"<</Type /Outlines/Count 0>>");
        if encrypt {
            push_obj(13, b"<</Filter /Standard/V 1/R 2/O <00>/U <00>/P -4>>");
        }
        let xref_off = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len() + 1).as_bytes());
        for (_, off) in offs {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        let enc_entry = if encrypt { "/Encrypt 13 0 R" } else { "" };
        pdf.extend_from_slice(format!("trailer\n<</Size {}/Root 1 0 R{enc_entry}>>\nstartxref\n{xref_off}\n%%EOF\n", if encrypt { 14 } else { 13 }).as_bytes());
        pdf
    }

    #[test]
    fn parses_page_ranges_and_errors() {
        assert_eq!(parse_page_range("1-3, 7, 10-12", 15).unwrap(), vec![0, 1, 2, 6, 9, 10, 11]);
        assert_eq!(parse_page_range(" 5 , 3 , 3 ", 10).unwrap(), vec![4, 2, 2]);
        assert!(parse_page_range("", 5).is_err());
        assert!(parse_page_range("   ", 5).is_err());
        assert!(parse_page_range("1,,2", 5).is_err());
        assert!(parse_page_range("5-2", 5).is_err());
        assert!(parse_page_range("0", 5).is_err());
        assert!(parse_page_range("6", 5).is_err());
    }

    #[test]
    fn inherits_user_unit_drops_forbidden_keys_and_never_shares_pages_or_annots() {
        let raw: PdfData = Arc::new(build_synthetic_pdf(false)).into();
        let tmp = std::env::temp_dir().join(format!("pdf_extract_test_{}.pdf", std::process::id()));
        let cancel = AtomicBool::new(false);
        let stats = extract_and_verify(raw, &[0, 0], true, &tmp, &tmp, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(stats.page_count, 2);

        let extracted_bytes = std::fs::read(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        let text = String::from_utf8_lossy(&extracted_bytes);
        assert!(!text.contains("/Outlines"));
        assert!(!text.contains("/StructParents"));
        assert!(!text.contains("/Widget"));
        assert!(text.contains("/UserUnit 2"));
        assert!(text.contains("/Rotate 90"));
        assert!(text.contains("https://example.com"));

        let parsed = Pdf::new(Arc::new(extracted_bytes)).unwrap();
        assert_eq!(parsed.pages().len(), 2);
        let p0 = parsed.pages().get(0).unwrap();
        let p1 = parsed.pages().get(1).unwrap();
        assert_ne!(p0.raw().obj_id(), p1.raw().obj_id());
        // Shared content stream must appear only once in the extracted file.
        assert_eq!(p0.raw().get_ref(b"Contents"), p1.raw().get_ref(b"Contents"));
        assert_eq!(p0.raw().get_ref(b"Resources"), p1.raw().get_ref(b"Resources"));
        // Annotation objects must be distinct per page occurrence, and /P stripped.
        let a0: Vec<ObjRef> = p0.raw().get::<Array<'_>>(b"Annots").unwrap().raw_iter().filter_map(|x| x.as_obj_ref()).collect();
        let a1: Vec<ObjRef> = p1.raw().get::<Array<'_>>(b"Annots").unwrap().raw_iter().filter_map(|x| x.as_obj_ref()).collect();
        assert_eq!(a0.len(), 3); // Text, Popup, URI Link (Dest Link + Widget dropped)
        assert_eq!(a1.len(), 3);
        assert!(a0.iter().all(|r| !a1.contains(r)));
        for r in &a0 {
            let d = parsed.xref().get::<Dict<'_>>((*r).into()).unwrap();
            assert!(!d.contains_key(b"P"));
        }
    }

    #[test]
    fn refuses_encrypted_pdfs() {
        let raw: PdfData = Arc::new(build_synthetic_pdf(true)).into();
        let tmp = std::env::temp_dir().join(format!("pdf_extract_enc_{}.pdf", std::process::id()));
        let cancel = AtomicBool::new(false);
        let err = extract_pdf_to_path(raw, &[0], true, &tmp, &tmp, &cancel, &mut |_, _| {}).unwrap_err();
        assert!(err.to_lowercase().contains("encrypted"));
    }

    #[test]
    fn excludes_annotations_when_off_and_formats_default_path() {
        let raw: PdfData = Arc::new(build_synthetic_pdf(false)).into();
        let tmp = std::env::temp_dir().join(format!("pdf_extract_noannots_{}.pdf", std::process::id()));
        let cancel = AtomicBool::new(false);
        extract_and_verify(raw, &[1], false, &tmp, &tmp, &cancel, &mut |_, _| {}).unwrap();
        let bytes = std::fs::read(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        let parsed = Pdf::new(Arc::new(bytes)).unwrap();
        assert_eq!(parsed.pages().len(), 1);
        assert!(parsed.pages().get(0).unwrap().raw().get::<Array<'_>>(b"Annots").is_none());

        let def = default_extract_path(Path::new("C:\\docs\\Report.pdf"), "1-3, 7");
        assert_eq!(def, Path::new("C:\\docs\\Report - pages 1-3, 7.pdf"));
    }
}

#[cfg(all(test, feature = "memstats"))]
mod real_pdf_checks {
    use super::*;
    use crate::annot::{AnnotKind, AnnotState, Color, DEFAULT_NOTE_COLOR, TabAnnotations};
    use crate::document::{Document, TextBox};
    use std::time::Instant;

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

    fn mem_mb() -> (f64, f64, f64) {
        let mut pmc = ProcessMemoryCountersEx {
            cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
            ..Default::default()
        };
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
        let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
        (mb(pmc.working_set_size), mb(pmc.peak_working_set_size), mb(pmc.private_usage))
    }

    #[test]
    fn verify_real_pdfs_and_100_page_perf() {
        let dir = std::env::temp_dir().join(format!("pdf_extract_real_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let report_path = Path::new("Main Final Report.pdf");
        if report_path.exists() {
            let doc = HayroDocument::open(report_path).unwrap();
            let total = doc.page_count();
            let src_len = fs::metadata(report_path).unwrap().len();
            let data = doc.pdf_data().unwrap();
            println!("SOURCE Main Final Report.pdf: pages={total}, bytes={src_len}");

            for (label, range_str) in [("1-3", "1-3"), ("60", "60"), ("118-120", "118-120"), ("5,3,3", "5,3,3")] {
                let pages = parse_page_range(range_str, total).unwrap();
                let out = dir.join(format!("report_{}.pdf", label.replace(',', "_")));
                let cancel = AtomicBool::new(false);
                let st = extract_and_verify(data.clone(), &pages, true, &out, &out, &cancel, &mut |_, _| {}).unwrap();
                let reopened = HayroDocument::open(&out).unwrap();
                assert_eq!(reopened.page_count(), pages.len());
                println!("  report [{range_str}] -> pages={} objects={} bytes={} ({:.1} KB)", st.page_count, st.object_count, st.byte_len, st.byte_len as f64 / 1024.0);
                if range_str == "5,3,3" {
                    let pdf = Pdf::new(reopened.pdf_data().unwrap()).unwrap();
                    let ids: Vec<_> = (0..3).map(|i| pdf.pages().get(i).unwrap().raw().obj_id()).collect();
                    assert_ne!(ids[1], ids[2]);
                    println!("    [5,3,3] page obj ids = {:?}", ids);
                }
            }

            let pages_100 = parse_page_range("1-100", total).unwrap();
            let out_100 = dir.join("report_1-100.pdf");
            let cancel = AtomicBool::new(false);
            let before = mem_mb();
            let t0 = Instant::now();
            let st100 = extract_and_verify(data, &pages_100, true, &out_100, &out_100, &cancel, &mut |_, _| {}).unwrap();
            let dt = t0.elapsed();
            let after = mem_mb();
            println!(
                "  report [1-100] -> pages={} objects={} bytes={} ({:.2} MB) elapsed={:.2}s ws={:.1}->{:.1} MB peak_ws={:.1} MB priv={:.1}->{:.1} MB",
                st100.page_count, st100.object_count, st100.byte_len, st100.byte_len as f64 / (1024.0 * 1024.0),
                dt.as_secs_f64(), before.0, after.0, after.1, before.2, after.2
            );
        }

        let scanned_path = Path::new("scanned.pdf");
        if scanned_path.exists() {
            let doc = HayroDocument::open(scanned_path).unwrap();
            let src_len = fs::metadata(scanned_path).unwrap().len();
            let data = doc.pdf_data().unwrap();
            let pages = parse_page_range("1-2", doc.page_count()).unwrap();
            let out = dir.join("scanned_1-2.pdf");
            let cancel = AtomicBool::new(false);
            let st = extract_and_verify(data, &pages, true, &out, &out, &cancel, &mut |_, _| {}).unwrap();
            println!("SOURCE scanned.pdf: pages={}, bytes={src_len} -> [1-2] pages={} objects={} bytes={} ({:.1} KB)",
                doc.page_count(), st.page_count, st.object_count, st.byte_len, st.byte_len as f64 / 1024.0);
        }

        // Rotated page + saved sticky note & highlight test on Main Final Report p1 (or synthetic).
        if report_path.exists() {
            let doc = HayroDocument::open(report_path).unwrap();
            let base_marks = doc.page_markups(0).len();
            let mut store = TabAnnotations::default();
            store.insert_loaded_for_page(0, doc.page_markups(0));
            store.create_from_pages(
                AnnotKind::Highlight,
                Color::rgb(255, 224, 51),
                vec![(0, vec![TextBox { x: 72.0, y: 100.0, width: 120.0, height: 14.0 }])],
            );
            let nid = store.begin_new_note(0, (140.0, 160.0), 22.0, DEFAULT_NOTE_COLOR, "D:20261207120000Z".to_string());
            store.set_note_fields_live(nid, "Check note", DEFAULT_NOTE_COLOR, 22.0);
            store.finish_note_edit(nid, true, String::new(), DEFAULT_NOTE_COLOR, 22.0, AnnotState::New);

            let ann_src = dir.join("with_marks.pdf");
            doc.save_incremental_to_temp(store.items(), &ann_src).unwrap();
            let ann_doc = HayroDocument::open(&ann_src).unwrap();
            let ann_data = ann_doc.pdf_data().unwrap();

            let cancel = AtomicBool::new(false);
            let out_on = dir.join("marks_on.pdf");
            let st_on = extract_and_verify(ann_data.clone(), &[0], true, &out_on, &out_on, &cancel, &mut |_, _| {}).unwrap();
            let re_on = HayroDocument::open(&out_on).unwrap();
            assert_eq!(re_on.page_markups(0).len(), base_marks + 2);

            let out_off = dir.join("marks_off.pdf");
            let st_off = extract_and_verify(ann_data, &[0], false, &out_off, &out_off, &cancel, &mut |_, _| {}).unwrap();
            let re_off = HayroDocument::open(&out_off).unwrap();
            assert_eq!(re_off.page_markups(0).len(), 0);
            println!(
                "MARKS p1: base={base_marks} -> ON(objects={}, bytes={}, markups={}) vs OFF(objects={}, bytes={}, markups=0)",
                st_on.object_count, st_on.byte_len, re_on.page_markups(0).len(), st_off.object_count, st_off.byte_len
            );
        }

        // Rotated 90 / 270 synthetic PDF test
        let rot_raw: PdfData = Arc::new(tests::build_synthetic_pdf(false)).into();
        let out_rot = dir.join("rotated.pdf");
        let cancel = AtomicBool::new(false);
        let st_rot = extract_and_verify(rot_raw, &[0, 1], false, &out_rot, &out_rot, &cancel, &mut |_, _| {}).unwrap();
        let re_rot = HayroDocument::open(&out_rot).unwrap();
        assert_eq!(re_rot.page_size(0, 0), (600.0, 400.0)); // MediaBox [0 0 400 600] + /Rotate 90
        assert_eq!(re_rot.page_size(1, 0), (400.0, 600.0)); // explicit /Rotate 0
        println!("ROTATED test: pages={}, objects={}, bytes={}, sizes=({:?}, {:?})",
            st_rot.page_count, st_rot.object_count, st_rot.byte_len, re_rot.page_size(0, 0), re_rot.page_size(1, 0));

        let _ = fs::remove_dir_all(&dir);
    }
}
