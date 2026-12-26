use std::collections::{HashMap, HashSet};

use hayro::hayro_syntax::object::{Array, Dict, Name, Object, ObjectIdentifier, String as PdfString};
use hayro::hayro_syntax::Pdf;

use crate::annot_pdf::PagePdfMeta;
use crate::annot_read;

const MAX_OUTLINE_SIBLINGS: usize = 4096;
const MAX_TREE_DEPTH: usize = 32;

/// One lazy PDF outline item loaded for the sidebar Contents tree.
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineItem {
    pub title: String,
    pub page: Option<usize>,
    pub dest_y_pt: Option<f32>,
    pub first_child: Option<(u32, i32)>,
    pub depth: u16,
    pub expanded: bool,
}

/// Fast O(1) check for whether `/Root /Outlines /First` exists without loading items.
pub fn pdf_has_outline(pdf: &Pdf) -> bool {
    let Some(catalog) = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()) else {
        return false;
    };
    let Some(outlines) = catalog.get::<Dict<'_>>(b"Outlines") else {
        return false;
    };
    outlines.get_ref(b"First").is_some()
}

/// Load direct children of `parent_first` (or root `/Outlines /First` when `None`).
pub fn load_outline_level(
    pdf: &Pdf,
    parent_first: Option<(u32, i32)>,
    depth: u16,
) -> Vec<OutlineItem> {
    let Some(catalog) = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()) else {
        return Vec::new();
    };
    let start_id = match parent_first {
        Some((n, g)) => ObjectIdentifier::new(n, g),
        None => {
            let Some(outlines) = catalog.get::<Dict<'_>>(b"Outlines") else {
                return Vec::new();
            };
            let Some(first) = outlines.get_ref(b"First") else {
                return Vec::new();
            };
            first.into()
        }
    };

    let page_map = build_page_ref_map(pdf);
    let mut seen = HashSet::new();
    let mut cur = Some(start_id);
    let mut items = Vec::new();

    while let Some(id) = cur {
        if items.len() >= MAX_OUTLINE_SIBLINGS || !seen.insert(id) {
            break;
        }
        let Some(dict) = pdf.xref().get::<Dict<'_>>(id) else {
            break;
        };
        let title = dict
            .get::<PdfString<'_>>(b"Title")
            .map(|s| decode_pdf_text(s.as_bytes()))
            .unwrap_or_default();
        let (page, dest_y_pt) = resolve_outline_dest(pdf, &catalog, &dict, &page_map);
        let first_child = dict.get_ref(b"First").map(|r| (r.obj_number, r.gen_number));
        items.push(OutlineItem {
            title: if title.is_empty() { "(Untitled)".to_string() } else { title },
            page,
            dest_y_pt,
            first_child,
            depth,
            expanded: false,
        });
        cur = dict.get_ref(b"Next").map(ObjectIdentifier::from);
    }
    items
}

/// Find the title of the deepest PDF outline entry pointing to `target_page`.
pub fn find_deepest_title_for_page(pdf: &Pdf, target_page: usize) -> Option<String> {
    let catalog = pdf.xref().get::<Dict<'_>>(pdf.xref().root_id())?;
    let outlines = catalog.get::<Dict<'_>>(b"Outlines")?;
    let first = outlines.get_ref(b"First")?;
    let page_map = build_page_ref_map(pdf);
    let mut seen = HashSet::new();
    let mut stack = vec![(ObjectIdentifier::from(first), 0u16)];
    let mut best: Option<(u16, String)> = None;

    while let Some((id, depth)) = stack.pop() {
        if seen.len() >= 8192 || !seen.insert(id) {
            continue;
        }
        let Some(dict) = pdf.xref().get::<Dict<'_>>(id) else {
            continue;
        };
        if let Some(next) = dict.get_ref(b"Next") {
            stack.push((ObjectIdentifier::from(next), depth));
        }
        if (depth as usize) < MAX_TREE_DEPTH {
            if let Some(child) = dict.get_ref(b"First") {
                stack.push((ObjectIdentifier::from(child), depth + 1));
            }
        }
        let (page, _) = resolve_outline_dest(pdf, &catalog, &dict, &page_map);
        if page == Some(target_page) {
            if let Some(raw) = dict.get::<PdfString<'_>>(b"Title").map(|s| decode_pdf_text(s.as_bytes())) {
                let clean = collapse_spaces(&raw);
                if !clean.is_empty() && best.as_ref().is_none_or(|(d, _)| depth > *d) {
                    best = Some((depth, clean));
                }
            }
        }
    }
    best.map(|(_, t)| t)
}

pub fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn build_page_ref_map(pdf: &Pdf) -> HashMap<(u32, i32), usize> {
    let pages = pdf.pages();
    let mut map = HashMap::with_capacity(pages.len());
    for (idx, p) in pages.iter().enumerate() {
        if let Some(id) = p.raw().obj_id() {
            map.insert((id.obj_number, id.gen_number), idx);
        }
    }
    map
}

fn resolve_outline_dest(
    pdf: &Pdf,
    catalog: &Dict<'_>,
    item: &Dict<'_>,
    page_map: &HashMap<(u32, i32), usize>,
) -> (Option<usize>, Option<f32>) {
    if let Some(arr) = extract_dest_array(catalog, item) {
        return parse_dest_array(pdf, &arr, page_map);
    }
    if let Some(action) = item.get::<Dict<'_>>(b"A") {
        let is_goto = action
            .get::<Name<'_>>(b"S")
            .is_some_and(|n| n.as_ref() == b"GoTo");
        if is_goto {
            if let Some(arr) = resolve_dest_obj(catalog, action.get::<Object<'_>>(b"D")) {
                return parse_dest_array(pdf, &arr, page_map);
            }
        }
    }
    (None, None)
}

fn extract_dest_array<'a>(
    catalog: &Dict<'a>,
    item: &Dict<'a>,
) -> Option<Array<'a>> {
    resolve_dest_obj(catalog, item.get::<Object<'a>>(b"Dest"))
}

fn resolve_dest_obj<'a>(
    catalog: &Dict<'a>,
    raw: Option<Object<'a>>,
) -> Option<Array<'a>> {
    match raw? {
        Object::Array(a) => Some(a),
        Object::Dict(d) => d.get::<Array<'a>>(b"D"),
        Object::Name(n) => lookup_named_dest(catalog, n.as_ref()),
        Object::String(s) => lookup_named_dest(catalog, s.as_bytes()),
        _ => None,
    }
}

fn lookup_named_dest<'a>(
    catalog: &Dict<'a>,
    key: &[u8],
) -> Option<Array<'a>> {
    if let Some(dests) = catalog.get::<Dict<'a>>(b"Dests") {
        if let Some(found) = dests.get::<Object<'a>>(key) {
            return match found {
                Object::Array(a) => Some(a),
                Object::Dict(d) => d.get::<Array<'a>>(b"D"),
                _ => None,
            };
        }
    }
    let names_dict = catalog.get::<Dict<'a>>(b"Names")?.get::<Dict<'a>>(b"Dests")?;
    let val = search_name_tree(&names_dict, key, 0)?;
    match val {
        Object::Array(a) => Some(a),
        Object::Dict(d) => d.get::<Array<'a>>(b"D"),
        _ => None,
    }
}

fn search_name_tree<'a>(
    node: &Dict<'a>,
    key: &[u8],
    depth: usize,
) -> Option<Object<'a>> {
    if depth >= MAX_TREE_DEPTH {
        return None;
    }
    if let Some(limits) = node.get::<Array<'a>>(b"Limits") {
        let mut it = limits.iter::<PdfString<'a>>();
        let lo = it.next()?;
        let hi = it.next()?;
        if key < lo.as_bytes() || key > hi.as_bytes() {
            return None;
        }
    }
    if let Some(arr) = node.get::<Array<'a>>(b"Names") {
        let mut it = arr.iter::<Object<'a>>();
        while let Some(k_obj) = it.next() {
            let v_obj = it.next()?;
            if let Object::String(k_str) = k_obj {
                if k_str.as_bytes() == key {
                    return Some(v_obj);
                }
            }
        }
    }
    if let Some(kids) = node.get::<Array<'a>>(b"Kids") {
        for kid in kids.iter::<Dict<'a>>() {
            if let Some(hit) = search_name_tree(&kid, key, depth + 1) {
                return Some(hit);
            }
        }
    }
    None
}

fn parse_dest_array(
    pdf: &Pdf,
    arr: &Array<'_>,
    page_map: &HashMap<(u32, i32), usize>,
) -> (Option<usize>, Option<f32>) {
    let Some(page_id) = parse_leading_obj_ref(arr.data()) else {
        return (None, None);
    };
    let Some(&page_idx) = page_map.get(&page_id) else {
        return (None, None);
    };
    let mut it = arr.iter::<Object<'_>>();
    let _page = it.next();
    let Some(Object::Name(mode)) = it.next() else {
        return (Some(page_idx), None);
    };
    let user_y = match mode.as_ref() {
        b"XYZ" => {
            let _left = it.next();
            it.next().and_then(as_f64)
        }
        b"FitH" | b"FitBH" => it.next().and_then(as_f64),
        b"FitR" => {
            let _l = it.next();
            let _b = it.next();
            let _r = it.next();
            it.next().and_then(as_f64)
        }
        _ => None,
    };
    let dest_y_pt = user_y.and_then(|uy| {
        let page = pdf.pages().get(page_idx)?;
        let cb = page.intersected_crop_box();
        let meta = PagePdfMeta {
            crop_box: (cb.x0, cb.y0, cb.x1, cb.y1),
            rotate_deg: 0,
        };
        let (_, py) = annot_read::pdf_user_to_page_pt(meta, cb.x0, uy);
        Some(py.max(0.0) as f32)
    });
    (Some(page_idx), dest_y_pt)
}

fn parse_leading_obj_ref(data: &[u8]) -> Option<(u32, i32)> {
    let mut i = 0;
    let skip_ws = |idx: &mut usize| {
        while *idx < data.len() {
            if data[*idx] == b'%' {
                while *idx < data.len() && data[*idx] != b'\n' && data[*idx] != b'\r' {
                    *idx += 1;
                }
            } else if data[*idx].is_ascii_whitespace() {
                *idx += 1;
            } else {
                break;
            }
        }
    };
    skip_ws(&mut i);
    if data.get(i) == Some(&b'[') {
        i += 1;
    }
    skip_ws(&mut i);
    let n0 = i;
    while i < data.len() && data[i].is_ascii_digit() {
        i += 1;
    }
    let obj_num: u32 = std::str::from_utf8(&data[n0..i]).ok()?.parse().ok()?;
    skip_ws(&mut i);
    let g0 = i;
    while i < data.len() && data[i].is_ascii_digit() {
        i += 1;
    }
    let gen_num: i32 = std::str::from_utf8(&data[g0..i]).ok()?.parse().ok()?;
    skip_ws(&mut i);
    (data.get(i) == Some(&b'R')).then_some((obj_num, gen_num))
}

fn as_f64(obj: Object<'_>) -> Option<f64> {
    match obj {
        Object::Number(n) => Some(n.as_f64()),
        _ => None,
    }
}

/// Decode PDF literal/hex string bytes (UTF-16BE, UTF-8 BOM, or PDFDocEncoding) to UTF-8.
pub fn decode_pdf_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return char::decode_utf16(units)
            .map(|r| r.unwrap_or('\u{FFFD}'))
            .collect();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    bytes.iter().map(|&b| pdf_doc_char(b)).collect()
}

fn pdf_doc_char(b: u8) -> char {
    match b {
        0x00..=0x7F => b as char,
        0x80 => '\u{2022}',
        0x81 => '\u{2020}',
        0x82 => '\u{2021}',
        0x83 => '\u{2026}',
        0x84 => '\u{2014}',
        0x85 => '\u{2013}',
        0x86 => '\u{0192}',
        0x87 => '\u{2044}',
        0x88 => '\u{2039}',
        0x89 => '\u{203A}',
        0x8A => '\u{2212}',
        0x8B => '\u{2030}',
        0x8C => '\u{201E}',
        0x8D => '\u{201C}',
        0x8E => '\u{201D}',
        0x8F => '\u{2018}',
        0x90 => '\u{2019}',
        0x91 => '\u{201A}',
        0x92 => '\u{2122}',
        0x93 => '\u{FB01}',
        0x94 => '\u{FB02}',
        0x95 => '\u{0141}',
        0x96 => '\u{0152}',
        0x97 => '\u{0160}',
        0x98 => '\u{0178}',
        0x99 => '\u{017D}',
        0x9A => '\u{0131}',
        0x9B => '\u{0142}',
        0x9C => '\u{0153}',
        0x9D => '\u{0161}',
        0x9E => '\u{017E}',
        0xA0 => '\u{20AC}',
        _ => char::from(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn build_outline_test_pdf() -> Vec<u8> {
        let objs = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R /Outlines 5 0 R /Names << /Dests 8 0 R >> >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
            "4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>\nendobj\n",
            "5 0 obj\n<< /Type /Outlines /First 6 0 R /Last 7 0 R >>\nendobj\n",
            "6 0 obj\n<< /Title (Chapter 1) /Parent 5 0 R /Next 7 0 R /First 9 0 R /Last 9 0 R /Dest [3 0 R /XYZ 0 692 0] >>\nendobj\n",
            "7 0 obj\n<< /Title <FEFF092A09430937094D0920> /Parent 5 0 R /Prev 6 0 R /A << /S /GoTo /D (sec2) >> >>\nendobj\n",
            "8 0 obj\n<< /Names [(sec2) [4 0 R /FitH 500]] >>\nendobj\n",
            "9 0 obj\n<< /Title (Sub 1.1) /Parent 6 0 R /Dest [4 0 R /Fit] >>\nendobj\n",
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for o in objs {
            offs.push(out.len());
            out.extend_from_slice(o.as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for off in offs {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    #[test]
    fn loads_lazy_outline_utf16_and_named_dest_tree() {
        let data = Arc::new(build_outline_test_pdf());
        let pdf = Pdf::new(data).unwrap();
        let roots = load_outline_level(&pdf, None, 0);
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].title, "Chapter 1");
        assert_eq!(roots[0].page, Some(0));
        assert!((roots[0].dest_y_pt.unwrap() - 100.0).abs() < 0.1);
        assert!(roots[0].first_child.is_some());

        // Named destination & UTF-16BE Hindi title
        assert_eq!(roots[1].title, "पृष्ठ");
        assert_eq!(roots[1].page, Some(1));
        assert!((roots[1].dest_y_pt.unwrap() - 292.0).abs() < 0.1);

        // Lazy load children only when expanding node 0
        let children = load_outline_level(&pdf, roots[0].first_child, 1);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].title, "Sub 1.1");
        assert_eq!(children[0].depth, 1);
        assert_eq!(children[0].page, Some(1));
        assert_eq!(find_deepest_title_for_page(&pdf, 0).as_deref(), Some("Chapter 1"));
        assert_eq!(find_deepest_title_for_page(&pdf, 1).as_deref(), Some("Sub 1.1"));
    }
}
