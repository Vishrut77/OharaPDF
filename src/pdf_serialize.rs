use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Number, ObjRef, Object, ObjectIdentifier, Stream};

use crate::pdfwrite;

/// Callback type for mapping an indirect reference to a rewritten `(obj_num, gen_num)` or `None` -> `null`.
pub type RefMapper<'a> = &'a mut dyn FnMut(ObjRef) -> Option<(u32, u16)>;

/// Write `%PDF-x.y` header and binary marker line, returning bytes written.
pub fn write_pdf_header(out: &mut dyn Write, version: &str) -> Result<usize, String> {
    let header = format!("%PDF-{version}\n");
    let marker: [u8; 6] = [b'%', 0xE2, 0xE3, 0xCF, 0xD3, b'\n'];
    out.write_all(header.as_bytes()).map_err(io_err)?;
    out.write_all(&marker).map_err(io_err)?;
    Ok(header.len() + marker.len())
}

/// Write a classic PDF cross-reference table (including free entry 0) and standalone trailer.
pub fn write_standalone_xref(
    out: &mut dyn Write,
    xref_off: usize,
    entries: &[(u32, usize)],
    root_id: u32,
    info_id: Option<u32>,
    file_id: &[u8; 16],
) -> Result<(), String> {
    let mut sorted: Vec<(u32, u16, usize)> = Vec::with_capacity(entries.len() + 1);
    sorted.push((0, 65535, 0));
    for &(id, off) in entries {
        if id > 0 {
            sorted.push((id, 0, off));
        }
    }
    sorted.sort_by_key(|e| e.0);
    let size = sorted.last().map_or(1, |e| e.0 + 1);

    out.write_all(b"xref\n").map_err(io_err)?;
    for (start, run) in pdfwrite::group_runs_pub(&sorted) {
        writeln!(out, "{start} {}", run.len()).map_err(io_err)?;
        for &(id, gen_num, off) in run {
            let tag = if id == 0 { 'f' } else { 'n' };
            writeln!(out, "{off:010} {gen_num:05} {tag} ").map_err(io_err)?;
        }
    }

    let hex = format_hex_bytes(file_id);
    write!(out, "trailer\n<</Size {size}/Root {root_id} 0 R").map_err(io_err)?;
    if let Some(info) = info_id {
        write!(out, "/Info {info} 0 R").map_err(io_err)?;
    }
    write!(out, "/ID [{hex} {hex}]>>\nstartxref\n{xref_off}\n%%EOF\n").map_err(io_err)
}

/// Generate a fresh 16-byte file identifier seeded by timestamp, process ID, and target path.
pub fn fresh_file_id(seed_bytes: &[u8]) -> [u8; 16] {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0u128, |d| d.as_nanos());
    let mut h1 = (nanos as u64) ^ ((nanos >> 64) as u64) ^ (std::process::id() as u64);
    let mut h2 = 0x9E37_79B9_7F4A_7C15u64;
    for &b in seed_bytes {
        h1 = h1.rotate_left(7) ^ (b as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h2 = h2.wrapping_add(b as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    }
    h1 ^= h1 >> 30;
    h2 ^= h2 >> 29;
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&h1.to_be_bytes());
    out[8..].copy_from_slice(&h2.to_be_bytes());
    out
}

/// Serialize one indirect object (`{id} 0 obj\n...\nendobj\n`) and return bytes written.
pub fn write_indirect_object(
    out: &mut dyn Write,
    obj_id: u32,
    obj: &Object<'_>,
    map_ref: RefMapper<'_>,
) -> Result<usize, String> {
    if let Object::Stream(stream) = obj {
        return write_stream_object(out, obj_id, stream, map_ref);
    }
    let mut buf = Vec::with_capacity(256);
    write!(buf, "{obj_id} 0 obj\n").map_err(io_err)?;
    write_object(&mut buf, obj, map_ref)?;
    buf.extend_from_slice(b"\nendobj\n");
    out.write_all(&buf).map_err(io_err)?;
    Ok(buf.len())
}

/// Write a stream object copying `stream.raw_data()` directly to `out` without full buffering.
pub fn write_stream_object(
    out: &mut dyn Write,
    obj_id: u32,
    stream: &Stream<'_>,
    map_ref: RefMapper<'_>,
) -> Result<usize, String> {
    let raw = stream.raw_data();
    let mut head = Vec::with_capacity(256);
    write!(head, "{obj_id} 0 obj\n<<").map_err(io_err)?;
    for (key, val) in stream.dict().entries() {
        if key.as_ref() == b"Length" {
            continue;
        }
        write_name(&mut head, key.as_ref())?;
        head.push(b' ');
        write_maybe_ref(&mut head, &val, map_ref)?;
    }
    write!(head, "/Length {}>>\nstream\n", raw.len()).map_err(io_err)?;
    out.write_all(&head).map_err(io_err)?;
    out.write_all(raw.as_ref()).map_err(io_err)?;
    let tail = b"\nendstream\nendobj\n";
    out.write_all(tail).map_err(io_err)?;
    Ok(head.len() + raw.len() + tail.len())
}

/// Write a `MaybeRef<Object>` value, rewriting references through `map_ref`.
pub fn write_maybe_ref(
    out: &mut Vec<u8>,
    val: &MaybeRef<Object<'_>>,
    map_ref: RefMapper<'_>,
) -> Result<(), String> {
    write_maybe_ref_depth(out, val, map_ref, 0)
}

fn write_maybe_ref_depth(
    out: &mut Vec<u8>,
    val: &MaybeRef<Object<'_>>,
    map_ref: RefMapper<'_>,
    depth: usize,
) -> Result<(), String> {
    if depth > crate::safe_alloc::MAX_RECURSION_DEPTH {
        return Err("PDF object nesting exceeds maximum depth (200).".to_string());
    }
    match val {
        MaybeRef::Ref(r) => match map_ref(*r) {
            Some((id, g)) => write!(out, "{id} {g} R").map_err(io_err),
            None => {
                out.extend_from_slice(b"null");
                Ok(())
            }
        },
        MaybeRef::NotRef(obj) => write_object_depth(out, obj, map_ref, depth + 1),
    }
}

/// Serialize a direct PDF `Object` into `out`.
pub fn write_object(out: &mut Vec<u8>, obj: &Object<'_>, map_ref: RefMapper<'_>) -> Result<(), String> {
    write_object_depth(out, obj, map_ref, 0)
}

fn write_object_depth(
    out: &mut Vec<u8>,
    obj: &Object<'_>,
    map_ref: RefMapper<'_>,
    depth: usize,
) -> Result<(), String> {
    if depth > crate::safe_alloc::MAX_RECURSION_DEPTH {
        return Err("PDF object nesting exceeds maximum depth (200).".to_string());
    }
    match obj {
        Object::Null(_) => {
            out.extend_from_slice(b"null");
            Ok(())
        }
        Object::Boolean(b) => {
            out.extend_from_slice(if *b { b"true" } else { b"false" });
            Ok(())
        }
        Object::Number(n) => write_number(out, *n),
        Object::String(s) => write_pdf_string(out, s.as_bytes()),
        Object::Name(n) => write_name(out, n.as_ref()),
        Object::Array(arr) => write_array_depth(out, arr, map_ref, depth + 1),
        Object::Dict(dict) => write_dict_depth(out, dict, map_ref, depth + 1),
        Object::Stream(_) => Err("Unexpected inline stream object.".to_string()),
    }
}

/// Serialize a PDF `Dict` into `out`, applying `map_ref` to all values.
#[allow(dead_code)]
pub fn write_dict(out: &mut Vec<u8>, dict: &Dict<'_>, map_ref: RefMapper<'_>) -> Result<(), String> {
    write_dict_depth(out, dict, map_ref, 0)
}

fn write_dict_depth(
    out: &mut Vec<u8>,
    dict: &Dict<'_>,
    map_ref: RefMapper<'_>,
    depth: usize,
) -> Result<(), String> {
    if depth > crate::safe_alloc::MAX_RECURSION_DEPTH {
        return Err("PDF dictionary nesting exceeds maximum depth (200).".to_string());
    }
    out.extend_from_slice(b"<<");
    for (key, val) in dict.entries() {
        write_name(out, key.as_ref())?;
        out.push(b' ');
        write_maybe_ref_depth(out, &val, map_ref, depth + 1)?;
    }
    out.extend_from_slice(b">>");
    Ok(())
}

fn write_array_depth(
    out: &mut Vec<u8>,
    arr: &Array<'_>,
    map_ref: RefMapper<'_>,
    depth: usize,
) -> Result<(), String> {
    if depth > crate::safe_alloc::MAX_RECURSION_DEPTH {
        return Err("PDF array nesting exceeds maximum depth (200).".to_string());
    }
    out.push(b'[');
    for (i, item) in arr.raw_iter().enumerate() {
        if i > 0 {
            out.push(b' ');
        }
        write_maybe_ref_depth(out, &item, map_ref, depth + 1)?;
    }
    out.push(b']');
    Ok(())
}

/// Serialize a PDF name `/...`, escaping delimiters, whitespace, control bytes, `#`, and non-ASCII as `#XX`.
pub fn write_name(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    out.push(b'/');
    for &b in bytes {
        if is_regular_name_byte(b) {
            out.push(b);
        } else {
            write!(out, "#{b:02X}").map_err(io_err)?;
        }
    }
    Ok(())
}

fn is_regular_name_byte(b: u8) -> bool {
    (0x21..=0x7E).contains(&b)
        && !matches!(b, b'#' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// Serialize a PDF string cleanly using escaped literal syntax for printable ASCII or `<hex>` for binary.
pub fn write_pdf_string(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    let use_literal = bytes.iter().all(|&b| matches!(b, 0x20..=0x7E | b'\n' | b'\r' | b'\t'));
    if !use_literal {
        out.push(b'<');
        for &b in bytes {
            write!(out, "{b:02X}").map_err(io_err)?;
        }
        out.push(b'>');
        return Ok(());
    }
    out.push(b'(');
    for &b in bytes {
        match b {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(b);
            }
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            _ => out.push(b),
        }
    }
    out.push(b')');
    Ok(())
}

/// Serialize a PDF number without scientific notation (`1e-5`).
pub fn write_number(out: &mut Vec<u8>, n: Number) -> Result<(), String> {
    let f = n.as_f64();
    if !f.is_finite() {
        out.push(b'0');
        return Ok(());
    }
    let i = n.as_i64();
    if (i as f64) == f && f.fract() == 0.0 {
        return write!(out, "{i}").map_err(io_err);
    }
    let formatted = format!("{f:.6}");
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    let clean = if trimmed.is_empty() || trimmed == "-0" { "0" } else { trimmed };
    out.extend_from_slice(clean.as_bytes());
    Ok(())
}

/// Convert `ObjectIdentifier` to a `ObjRef` pair key helper.
pub fn obj_id_from_ref(r: ObjRef) -> ObjectIdentifier {
    ObjectIdentifier::new(r.obj_number, r.gen_number)
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2 + 2);
    out.push('<');
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02X}");
    }
    out.push('>');
    out
}

fn io_err(e: std::io::Error) -> String {
    format!("Failed writing PDF output: {e}")
}

#[cfg(test)]
mod tests {
    use hayro::hayro_syntax::Pdf;
    use hayro::hayro_syntax::object::{Dict, MaybeRef, Name, ObjRef, Object};
    use std::sync::Arc;

    use super::*;

    #[test]
    fn serializes_names_strings_numbers_and_dicts() {
        let mut s = Vec::new();
        write_name(&mut s, b"Arial Bold/1#2").unwrap();
        assert_eq!(std::str::from_utf8(&s).unwrap(), "/Arial#20Bold#2F1#232");

        let mut lit = Vec::new();
        write_pdf_string(&mut lit, b"a(b)\\c\nd\re").unwrap();
        assert_eq!(std::str::from_utf8(&lit).unwrap(), "(a\\(b\\)\\\\c\\nd\\re)");

        let mut bin = Vec::new();
        write_pdf_string(&mut bin, &[0xFE, 0xFF, 0x00, 0x41]).unwrap();
        assert_eq!(std::str::from_utf8(&bin).unwrap(), "<FEFF0041>");

        let mut num = Vec::new();
        write_number(&mut num, Number::from_f32(1e-5)).unwrap();
        assert_eq!(std::str::from_utf8(&num).unwrap(), "0.00001");
    }

    #[test]
    fn round_trips_dict_and_name_through_hayro_syntax() {
        let mut src = Vec::new();
        src.extend_from_slice(b"%PDF-1.4\n");
        let o1 = src.len();
        src.extend_from_slice(b"1 0 obj\n<</Type /Catalog/Pages 2 0 R>>\nendobj\n");
        let o2 = src.len();
        src.extend_from_slice(b"2 0 obj\n<</Type /Pages/Kids [3 0 R]/Count 1>>\nendobj\n");
        let o3 = src.len();
        src.extend_from_slice(b"3 0 obj\n<</Type /Page/Parent 2 0 R/Title (Hello \\(PDF\\)\\nNext)/Special#20Key [1 2 3]/Ref 9 0 R>>\nendobj\n");
        let xref = src.len();
        src.extend_from_slice(format!("xref\n0 4\n0000000000 65535 f \n{o1:010} 00000 n \n{o2:010} 00000 n \n{o3:010} 00000 n \ntrailer\n<</Size 4/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n").as_bytes());

        let parsed = Pdf::new(Arc::new(src)).unwrap();
        let dict = parsed.pages().get(0).unwrap().raw();
        let mut out = Vec::new();
        write_dict(&mut out, dict, &mut |r| Some((r.obj_number + 10, 0))).unwrap();

        let out_str = std::str::from_utf8(&out).unwrap();
        assert!(out_str.contains("/Special#20Key [1 2 3]"));
        assert!(out_str.contains("/Ref 19 0 R"));
        assert!(out_str.contains("/Title (Hello \\(PDF\\)\\nNext)"));

        let mut src2 = Vec::new();
        src2.extend_from_slice(b"%PDF-1.4\n");
        let x1 = src2.len();
        src2.extend_from_slice(b"1 0 obj\n<</Type /Catalog/Pages 2 0 R>>\nendobj\n");
        let x2 = src2.len();
        src2.extend_from_slice(b"2 0 obj\n<</Type /Pages/Kids [3 0 R]/Count 1>>\nendobj\n");
        let x3 = src2.len();
        src2.extend_from_slice(b"3 0 obj\n");
        src2.extend_from_slice(&out);
        src2.extend_from_slice(b"\nendobj\n");
        let xr2 = src2.len();
        src2.extend_from_slice(format!("xref\n0 4\n0000000000 65535 f \n{x1:010} 00000 n \n{x2:010} 00000 n \n{x3:010} 00000 n \ntrailer\n<</Size 4/Root 1 0 R>>\nstartxref\n{xr2}\n%%EOF\n").as_bytes());
        let p2 = Pdf::new(Arc::new(src2)).unwrap();
        let d2: &Dict<'_> = p2.pages().get(0).unwrap().raw();
        assert_eq!(d2.get::<Name<'_>>(b"Type").unwrap().as_ref(), b"Page");
        assert_eq!(d2.get::<hayro::hayro_syntax::object::String<'_>>(b"Title").unwrap().as_bytes(), b"Hello (PDF)\nNext");
        assert!(d2.contains_key(b"Special Key"));
        match d2.get_raw::<Object<'_>>(b"Ref").unwrap() {
            MaybeRef::Ref(r) => assert_eq!(r, ObjRef::new(19, 0)),
            MaybeRef::NotRef(_) => panic!("expected indirect ref"),
        }
    }

    #[test]
    fn standalone_xref_has_entry_zero_and_parses_in_hayro() {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let off1 = pdf.len();
        pdf.extend_from_slice(b"1 0 obj\n<</Type /Catalog/Pages 2 0 R>>\nendobj\n");
        let off2 = pdf.len();
        pdf.extend_from_slice(b"2 0 obj\n<</Type /Pages/Kids [3 0 R]/Count 1>>\nendobj\n");
        let off3 = pdf.len();
        pdf.extend_from_slice(b"3 0 obj\n<</Type /Page/Parent 2 0 R/MediaBox [0 0 200 200]>>\nendobj\n");
        let xref_off = pdf.len();
        let id = [0x11u8; 16];
        write_standalone_xref(&mut pdf, xref_off, &[(1, off1), (2, off2), (3, off3)], 1, None, &id).unwrap();

        let text = std::str::from_utf8(&pdf[xref_off..]).unwrap();
        assert!(text.contains("xref\n0 4\n0000000000 65535 f \n"));
        assert!(!text.contains("/Prev"));

        let parsed = Pdf::new(Arc::new(pdf)).unwrap();
        assert_eq!(parsed.pages().len(), 1);
    }
}
