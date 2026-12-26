use std::io::Write;

/// Cross-reference format used by a PDF revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XRefKind {
    Table,
    Stream,
}

/// Essential entries extracted from the latest trailer or xref stream dictionary.
#[derive(Debug, PartialEq, Eq)]
pub struct TrailerInfo<'a> {
    pub kind: XRefKind,
    pub prev_startxref: usize,
    pub size: u32,
    pub root: &'a [u8],
    pub info: Option<&'a [u8]>,
    pub id: Option<&'a [u8]>,
}

/// Locate the final `startxref` offset in `data`.
pub fn find_last_startxref(data: &[u8]) -> Option<usize> {
    let needle = b"startxref";
    let mut i = data.len().checked_sub(needle.len())?;
    loop {
        if &data[i..i + needle.len()] == needle {
            let mut p = skip_ws(data, i + needle.len());
            let start = p;
            while p < data.len() && data[p].is_ascii_digit() {
                p += 1;
            }
            if p > start {
                let s = std::str::from_utf8(&data[start..p]).ok()?;
                return s.parse::<usize>().ok();
            }
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

/// Parse xref kind and trailer metadata from the revision at the final `startxref`.
pub fn parse_trailer_info(data: &[u8]) -> Result<TrailerInfo<'_>, String> {
    let prev = find_last_startxref(data).ok_or_else(|| "Missing startxref in PDF.".to_string())?;
    if prev >= data.len() {
        return Err("Invalid startxref offset.".to_string());
    }
    let pos = skip_ws(data, prev);
    let (kind, dict_bytes) = if data[pos..].starts_with(b"xref") {
        let tr = find_bytes(data, pos, b"trailer")
            .ok_or_else(|| "Missing trailer after xref table.".to_string())?;
        let d_start = find_bytes(data, tr + 7, b"<<")
            .ok_or_else(|| "Missing trailer dictionary.".to_string())?;
        let d_end = find_dict_end(data, d_start)?;
        (XRefKind::Table, &data[d_start..d_end])
    } else {
        let d_start = find_bytes(data, pos, b"<<")
            .ok_or_else(|| "Missing xref stream dictionary.".to_string())?;
        let d_end = find_dict_end(data, d_start)?;
        (XRefKind::Stream, &data[d_start..d_end])
    };

    let entries = scan_dict_entries(dict_bytes)?;
    let val = |k: &[u8]| find_entry_span(&entries, k).map(|(_, s, e)| &dict_bytes[s..e]);
    if val(b"Encrypt").is_some() {
        return Err("Encrypted PDF files cannot be saved.".to_string());
    }
    let root = val(b"Root").ok_or_else(|| "Trailer dictionary is missing /Root.".to_string())?;
    let size = val(b"Size")
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let info = val(b"Info");
    let id = val(b"ID");

    Ok(TrailerInfo { kind, prev_startxref: prev, size, root, info, id })
}

/// Update an `/Annots` array slice (`[ ... ]`), removing `remove_refs` and appending `add_refs`.
pub fn patch_annots_array_ops(
    raw_array: &[u8],
    remove_refs: &[(u32, u16)],
    add_refs: &[(u32, u16)],
) -> Result<Vec<u8>, String> {
    if remove_refs.is_empty() {
        let trimmed = trim_ascii_end(raw_array);
        let Some(body) = trimmed.strip_suffix(b"]") else {
            return Err("Existing /Annots entry is not a valid array.".to_string());
        };
        let mut out = Vec::with_capacity(trimmed.len() + add_refs.len() * 14 + 2);
        out.extend_from_slice(trim_ascii_end(body));
        for &(id, gen_num) in add_refs {
            let _ = write!(out, " {id} {gen_num} R");
        }
        out.push(b']');
        return Ok(out);
    }

    let trimmed = trim_ascii(raw_array);
    let inner = trimmed
        .strip_prefix(b"[")
        .and_then(|s| s.strip_suffix(b"]"))
        .ok_or_else(|| "Existing /Annots entry is not a valid array.".to_string())?;
    let mut kept = Vec::new();
    let mut p = 0usize;
    while p < inner.len() {
        p = skip_ws_until(inner, p, inner.len());
        if p >= inner.len() {
            break;
        }
        let end = scan_value_end(inner, p, inner.len())?;
        let elem = &inner[p..end];
        let drop_it = parse_indirect_ref(elem).is_some_and(|r| remove_refs.contains(&r));
        if !drop_it {
            kept.push(elem);
        }
        p = end;
    }

    let mut out = Vec::with_capacity(trimmed.len() + add_refs.len() * 14 + 4);
    out.push(b'[');
    for (i, elem) in kept.iter().enumerate() {
        if i > 0 {
            out.push(b' ');
        }
        out.extend_from_slice(elem);
    }
    for &(id, gen_num) in add_refs {
        if !out.ends_with(b"[") {
            out.push(b' ');
        }
        let _ = write!(out, "{id} {gen_num} R");
    }
    out.push(b']');
    Ok(out)
}

/// Update `/Annots` inside a page dict (`raw_dict`), removing `remove_refs` and appending `add_refs`.
pub fn patch_page_dict_ops(
    raw_dict: &[u8],
    remove_refs: &[(u32, u16)],
    add_refs: &[(u32, u16)],
) -> Result<Vec<u8>, String> {
    let trimmed = trim_ascii(raw_dict);
    if !trimmed.starts_with(b"<<") || !trimmed.ends_with(b">>") {
        return Err("Page object is not a valid dictionary.".to_string());
    }
    let entries = scan_dict_entries(trimmed)?;
    if let Some((_, val_start, val_end)) = find_entry_span(&entries, b"Annots") {
        let patched_arr = patch_annots_array_ops(&trimmed[val_start..val_end], remove_refs, add_refs)?;
        let mut out = Vec::with_capacity(trimmed.len() + patched_arr.len());
        out.extend_from_slice(&trimmed[..val_start]);
        out.extend_from_slice(&patched_arr);
        out.extend_from_slice(&trimmed[val_end..]);
        return Ok(out);
    }

    let body = trim_ascii_end(&trimmed[..trimmed.len() - 2]);
    let mut out = Vec::with_capacity(trimmed.len() + add_refs.len() * 14 + 16);
    out.extend_from_slice(body);
    out.extend_from_slice(b" /Annots [");
    for (idx, &(id, gen_num)) in add_refs.iter().enumerate() {
        if idx > 0 {
            out.push(b' ');
        }
        let _ = write!(out, "{id} {gen_num} R");
    }
    out.extend_from_slice(b"]>>");
    Ok(out)
}

/// Replace or insert top-level keys in `raw_dict`, leaving every other entry byte-for-byte intact.
pub fn patch_dict_entries(raw_dict: &[u8], replacements: &[(&[u8], &[u8])]) -> Result<Vec<u8>, String> {
    let trimmed = trim_ascii(raw_dict);
    if !trimmed.starts_with(b"<<") || !trimmed.ends_with(b">>") {
        return Err("Object is not a valid PDF dictionary.".to_string());
    }
    let entries = scan_dict_entries(trimmed)?;
    let mut used = vec![false; replacements.len()];
    let mut out = Vec::with_capacity(trimmed.len() + 128);
    let mut cursor = 0usize;

    for e in &entries {
        if let Some(idx) = replacements.iter().position(|(k, _)| *k == e.key) {
            out.extend_from_slice(&trimmed[cursor..e.val_start]);
            out.extend_from_slice(replacements[idx].1);
            used[idx] = true;
            cursor = e.val_end;
        }
    }
    let tail = trim_ascii_end(&trimmed[cursor..trimmed.len() - 2]);
    out.extend_from_slice(tail);
    for (idx, &(k, v)) in replacements.iter().enumerate() {
        if !used[idx] {
            out.push(b' ');
            out.push(b'/');
            out.extend_from_slice(k);
            out.push(b' ');
            out.extend_from_slice(v);
        }
    }
    out.extend_from_slice(b">>");
    Ok(out)
}

fn parse_indirect_ref(elem: &[u8]) -> Option<(u32, u16)> {
    let s = std::str::from_utf8(trim_ascii(elem)).ok()?;
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() == 3 && parts[2] == "R" {
        let id = parts[0].parse::<u32>().ok()?;
        let gen_num = parts[1].parse::<u16>().ok()?;
        return Some((id, gen_num));
    }
    None
}

/// Stream `orig_data` unchanged followed by modified/new objects and a matching xref update.
pub fn write_incremental_pdf(
    orig_data: &[u8],
    trailer: &TrailerInfo<'_>,
    objects: &[(u32, u16, Vec<u8>)],
    min_next_id: u32,
    out: &mut dyn Write,
) -> Result<(), String> {
    let mut written = orig_data.len();
    out.write_all(orig_data).map_err(io_err)?;
    if orig_data.last() != Some(&b'\n') {
        out.write_all(b"\n").map_err(io_err)?;
        written += 1;
    }

    let mut sorted: Vec<(u32, u16, &[u8])> =
        objects.iter().map(|(id, g, b)| (*id, *g, b.as_slice())).collect();
    sorted.sort_by_key(|x| x.0);

    let mut offsets: Vec<(u32, u16, usize)> = Vec::with_capacity(sorted.len() + 1);
    let mut max_id = min_next_id.max(trailer.size).saturating_sub(1);
    for (id, gen_num, body) in sorted {
        max_id = max_id.max(id);
        let off = written;
        let head = format!("{id} {gen_num} obj\n");
        out.write_all(head.as_bytes()).map_err(io_err)?;
        out.write_all(body).map_err(io_err)?;
        out.write_all(b"\nendobj\n").map_err(io_err)?;
        written += head.len() + body.len() + 8;
        offsets.push((id, gen_num, off));
    }

    match trailer.kind {
        XRefKind::Table => write_xref_table(out, written, trailer, &offsets, max_id + 1),
        XRefKind::Stream => write_xref_stream(out, written, trailer, &mut offsets, max_id + 1),
    }
}

fn write_xref_table(
    out: &mut dyn Write,
    xref_off: usize,
    trailer: &TrailerInfo<'_>,
    entries: &[(u32, u16, usize)],
    size: u32,
) -> Result<(), String> {
    out.write_all(b"xref\n").map_err(io_err)?;
    for (start, run) in group_runs(entries) {
        writeln!(out, "{start} {}", run.len()).map_err(io_err)?;
        for &(_, gen_num, off) in run {
            writeln!(out, "{off:010} {gen_num:05} n ").map_err(io_err)?;
        }
    }
    out.write_all(b"trailer\n<<").map_err(io_err)?;
    write_trailer_fields(out, trailer, size)?;
    write!(out, ">>\nstartxref\n{xref_off}\n%%EOF\n").map_err(io_err)
}

fn write_xref_stream(
    out: &mut dyn Write,
    xref_off: usize,
    trailer: &TrailerInfo<'_>,
    entries: &mut Vec<(u32, u16, usize)>,
    xref_id: u32,
) -> Result<(), String> {
    entries.push((xref_id, 0, xref_off));
    entries.sort_by_key(|x| x.0);
    let size = xref_id + 1;
    let off_bytes: u8 = if xref_off <= u32::MAX as usize { 4 } else { 8 };
    let runs = group_runs(entries);

    let mut payload = Vec::with_capacity(entries.len() * (1 + off_bytes as usize + 2));
    for &(_, gen_num, off) in entries.iter() {
        payload.push(1);
        if off_bytes == 4 {
            payload.extend_from_slice(&(off as u32).to_be_bytes());
        } else {
            payload.extend_from_slice(&(off as u64).to_be_bytes());
        }
        payload.extend_from_slice(&gen_num.to_be_bytes());
    }

    write!(out, "{xref_id} 0 obj\n<</Type /XRef").map_err(io_err)?;
    write_trailer_fields(out, trailer, size)?;
    write!(out, "/W [1 {off_bytes} 2]/Index [").map_err(io_err)?;
    for (i, (start, run)) in runs.iter().enumerate() {
        if i > 0 {
            out.write_all(b" ").map_err(io_err)?;
        }
        write!(out, "{start} {}", run.len()).map_err(io_err)?;
    }
    write!(out, "]/Length {}>>\nstream\n", payload.len()).map_err(io_err)?;
    out.write_all(&payload).map_err(io_err)?;
    write!(out, "\nendstream\nendobj\nstartxref\n{xref_off}\n%%EOF\n").map_err(io_err)
}

fn write_trailer_fields(out: &mut dyn Write, tr: &TrailerInfo<'_>, size: u32) -> Result<(), String> {
    write!(out, "/Size {size}/Prev {}", tr.prev_startxref).map_err(io_err)?;
    out.write_all(b"/Root ").map_err(io_err)?;
    out.write_all(tr.root).map_err(io_err)?;
    if let Some(info) = tr.info {
        out.write_all(b"/Info ").map_err(io_err)?;
        out.write_all(info).map_err(io_err)?;
    }
    if let Some(id) = tr.id {
        out.write_all(b"/ID ").map_err(io_err)?;
        out.write_all(id).map_err(io_err)?;
    }
    Ok(())
}

pub(crate) fn group_runs_pub(entries: &[(u32, u16, usize)]) -> Vec<(u32, &[(u32, u16, usize)])> {
    group_runs(entries)
}

fn group_runs(entries: &[(u32, u16, usize)]) -> Vec<(u32, &[(u32, u16, usize)])> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let start = entries[i].0;
        let mut end = i + 1;
        while end < entries.len() && entries[end].0 == entries[end - 1].0 + 1 {
            end += 1;
        }
        runs.push((start, &entries[i..end]));
        i = end;
    }
    runs
}

struct DictEntrySpan<'a> {
    key: &'a [u8],
    val_start: usize,
    val_end: usize,
}

fn find_entry_span<'a>(entries: &[DictEntrySpan<'a>], key: &[u8]) -> Option<(&'a [u8], usize, usize)> {
    entries
        .iter()
        .find(|e| e.key == key)
        .map(|e| (e.key, e.val_start, e.val_end))
}

fn scan_dict_entries(dict: &[u8]) -> Result<Vec<DictEntrySpan<'_>>, String> {
    let mut p = skip_ws(dict, 2);
    let end = dict.len().saturating_sub(2);
    let mut out = Vec::new();
    while p < end {
        p = skip_ws_until(dict, p, end);
        if p >= end || dict[p] != b'/' {
            break;
        }
        let k_start = p + 1;
        p = scan_name_end(dict, k_start);
        let key = &dict[k_start..p];
        let val_start = skip_ws_until(dict, p, end);
        let val_end = scan_value_end(dict, val_start, end)?;
        out.push(DictEntrySpan { key, val_start, val_end });
        p = val_end;
    }
    Ok(out)
}

fn find_dict_end(data: &[u8], start: usize) -> Result<usize, String> {
    let mut depth = 0usize;
    let mut i = start;
    while i < data.len() {
        match data[i] {
            b'(' => i = skip_literal_str(data, i),
            b'%' => i = skip_comment(data, i),
            b'<' if data.get(i + 1) == Some(&b'<') => {
                depth += 1;
                i += 2;
            }
            b'>' if data.get(i + 1) == Some(&b'>') => {
                depth = depth.saturating_sub(1);
                i += 2;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => i += 1,
        }
    }
    Err("Unterminated PDF dictionary.".to_string())
}

fn scan_value_end(data: &[u8], start: usize, limit: usize) -> Result<usize, String> {
    if start >= limit {
        return Ok(start);
    }
    let mut i = match data[start] {
        b'<' if data.get(start + 1) == Some(&b'<') => find_dict_end(data, start)?,
        b'<' => skip_delimited(data, start + 1, b'>'),
        b'[' => skip_array(data, start, limit),
        b'(' => skip_literal_str(data, start),
        b'/' => scan_name_end(data, start + 1),
        _ => scan_primitive_or_ref(data, start, limit),
    };
    // Include trailing `<gen> R` if this token starts an indirect reference `<id> <gen> R`.
    if data[start].is_ascii_digit() {
        let mut t = skip_ws_until(data, i, limit);
        if t < limit && data[t].is_ascii_digit() {
            while t < limit && data[t].is_ascii_digit() {
                t += 1;
            }
            let r_pos = skip_ws_until(data, t, limit);
            if r_pos < limit && data[r_pos] == b'R' && is_delim_or_ws(data, r_pos + 1, limit) {
                i = r_pos + 1;
            }
        }
    }
    Ok(i.min(limit))
}

fn scan_primitive_or_ref(data: &[u8], mut i: usize, limit: usize) -> usize {
    while i < limit && !is_ws(data[i]) && !is_pdf_delim(data[i]) {
        i += 1;
    }
    i
}

fn is_delim_or_ws(data: &[u8], pos: usize, limit: usize) -> bool {
    pos >= limit || is_ws(data[pos]) || is_pdf_delim(data[pos])
}

fn skip_array(data: &[u8], start: usize, limit: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < limit {
        match data[i] {
            b'(' => i = skip_literal_str(data, i),
            b'%' => i = skip_comment(data, i),
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    limit
}

fn skip_literal_str(data: &[u8], start: usize) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < data.len() {
        match data[i] {
            b'\\' => i += 2,
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    data.len()
}

fn skip_delimited(data: &[u8], mut i: usize, end_byte: u8) -> usize {
    while i < data.len() {
        if data[i] == end_byte {
            return i + 1;
        }
        i += 1;
    }
    data.len()
}

fn skip_comment(data: &[u8], mut i: usize) -> usize {
    while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
        i += 1;
    }
    i
}

fn scan_name_end(data: &[u8], mut i: usize) -> usize {
    while i < data.len() && !is_ws(data[i]) && !is_pdf_delim(data[i]) {
        i += 1;
    }
    i
}

fn find_bytes(data: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    data[from..].windows(needle.len()).position(|w| w == needle).map(|p| from + p)
}

fn skip_ws(data: &[u8], i: usize) -> usize {
    skip_ws_until(data, i, data.len())
}

fn skip_ws_until(data: &[u8], mut i: usize, limit: usize) -> usize {
    while i < limit {
        if is_ws(data[i]) {
            i += 1;
        } else if data[i] == b'%' {
            i = skip_comment(data, i).min(limit);
        } else {
            break;
        }
    }
    i
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0x00)
}

fn is_pdf_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn trim_ascii(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if is_ws(b) { s = &s[1..]; } else { break; }
    }
    trim_ascii_end(s)
}

fn trim_ascii_end(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.last() {
        if is_ws(b) { s = &s[..s.len() - 1]; } else { break; }
    }
    s
}

fn io_err(e: std::io::Error) -> String {
    format!("Failed writing PDF data: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slice_of<'a>(dict: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
        let entries = scan_dict_entries(dict).ok()?;
        let (_, s, e) = find_entry_span(&entries, key)?;
        Some(&dict[s..e])
    }

    #[test]
    fn parses_classic_trailer_and_rejects_encrypted() {
        let pdf = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\nxref\n0 2\n0000000000 65535 f \n0000000009 00000 n \ntrailer\n<</Size 2/Root 1 0 R/Info 3 0 R/ID[<AA><BB>]>>\nstartxref\n29\n%%EOF\n";
        let tr = parse_trailer_info(pdf).unwrap();
        assert_eq!(tr.kind, XRefKind::Table);
        assert_eq!(tr.prev_startxref, 29);
        assert_eq!(tr.size, 2);
        assert_eq!(tr.root, b"1 0 R");
        assert_eq!(tr.info, Some(&b"3 0 R"[..]));
        assert_eq!(tr.id, Some(&b"[<AA><BB>]"[..]));

        let enc = b"%PDF-1.4\nxref\n0 1\n0000000000 65535 f \ntrailer\n<< /Size 1 /Root 1 0 R /Encrypt 4 0 R >>\nstartxref\n9\n%%EOF";
        assert!(parse_trailer_info(enc).is_err());
    }

    #[test]
    fn patches_annots_array_and_page_dict_preserving_other_entries() {
        assert_eq!(patch_annots_array_ops(b"[5 0 R 6 0 R]", &[], &[(9, 0), (10, 0)]).unwrap(), b"[5 0 R 6 0 R 9 0 R 10 0 R]");
        assert_eq!(patch_annots_array_ops(b"[5 0 R 6 0 R 7 0 R]", &[(6, 0)], &[(11, 0)]).unwrap(), b"[5 0 R 7 0 R 11 0 R]");
        assert_eq!(patch_annots_array_ops(b"[6 0 R]", &[(6, 0)], &[]).unwrap(), b"[]");

        let page_no_annots = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R >>";
        let p1 = patch_page_dict_ops(page_no_annots, &[], &[(12, 0)]).unwrap();
        assert_eq!(
            p1,
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Annots [12 0 R]>>"
        );

        let page_inline = b"<< /Type /Page /Annots [7 0 R 8 0 R] /Rotate 90 >>";
        let p2 = patch_page_dict_ops(page_inline, &[(7, 0)], &[(15, 0)]).unwrap();
        assert_eq!(p2, b"<< /Type /Page /Annots [8 0 R 15 0 R] /Rotate 90 >>");
        assert_eq!(slice_of(&p2, b"Rotate"), Some(&b"90"[..]));
    }

    #[test]
    fn patches_modified_annot_dict_keeping_extra_metadata() {
        let orig = b"<< /Type /Annot /Subtype /Highlight /T (Alice) /Contents (Note) /NM (abc) /C [1 1 0] /AP << /N 10 0 R >> >>";
        let patched = patch_dict_entries(
            orig,
            &[
                (b"C", b"[0.2314 0.5098 0.9647]"),
                (b"AP", b"<< /N 55 0 R >>"),
                (b"M", b"(D:20261205120000Z)"),
            ],
        )
        .unwrap();
        let s = std::str::from_utf8(&patched).unwrap();
        assert!(s.contains("/T (Alice)"));
        assert!(s.contains("/Contents (Note)"));
        assert!(s.contains("/NM (abc)"));
        assert!(s.contains("/C [0.2314 0.5098 0.9647]"));
        assert!(s.contains("/AP << /N 55 0 R >>"));
        assert!(s.contains("/M (D:20261205120000Z)"));
    }

    #[test]
    fn writes_incremental_table_and_stream_preserving_original_bytes() {
        let mut orig = Vec::from(&b"%PDF-1.4\n1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type/Pages/Kids[3 0 R]/Count 1>>\nendobj\n3 0 obj\n<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>\nendobj\n"[..]);
        let xref_pos = orig.len();
        orig.extend_from_slice(b"xref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000056 00000 n \n0000000109 00000 n \ntrailer\n<</Size 4/Root 1 0 R>>\n");
        orig.extend_from_slice(format!("startxref\n{xref_pos}\n%%EOF\n").as_bytes());
        let tr = parse_trailer_info(&orig).unwrap();
        assert_eq!(tr.kind, XRefKind::Table);
        let mut out = Vec::new();
        let updates = vec![
            (3, 0, b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200] /Annots [4 0 R]>>".to_vec()),
            (4, 0, b"<</Type/Annot>>".to_vec()),
        ];
        write_incremental_pdf(&orig, &tr, &updates, 4, &mut out).unwrap();
        assert!(out.starts_with(&orig));
        let tr2 = parse_trailer_info(&out).unwrap();
        assert_eq!(tr2.kind, XRefKind::Table);
        assert!(tr2.prev_startxref > xref_pos);
        assert_eq!(tr2.size, 5);
        assert!(String::from_utf8_lossy(&out).contains(&format!("/Prev {xref_pos}")));

        // Now verify XRefStream mode:
        let mut orig_stm = Vec::from(&b"%PDF-1.5\n1 0 obj\n<</Type/Catalog>>\nendobj\n"[..]);
        let stm_off = orig_stm.len();
        orig_stm.extend_from_slice(b"2 0 obj\n<</Type/XRef/Size 2/Root 1 0 R/W[1 3 1]/Length 10>>\nstream\n\x00\x00\x00\x00\xff\x01\x00\x00\x09\x00\nendstream\nendobj\n");
        orig_stm.extend_from_slice(format!("startxref\n{stm_off}\n%%EOF\n").as_bytes());
        let trs = parse_trailer_info(&orig_stm).unwrap();
        assert_eq!(trs.kind, XRefKind::Stream);
        let mut out_stm = Vec::new();
        write_incremental_pdf(&orig_stm, &trs, &updates, 4, &mut out_stm).unwrap();
        assert!(out_stm.starts_with(&orig_stm));
        let trs2 = parse_trailer_info(&out_stm).unwrap();
        assert_eq!(trs2.kind, XRefKind::Stream);
        assert!(trs2.prev_startxref > stm_off);
        assert_eq!(trs2.size, 6);
        assert!(String::from_utf8_lossy(&out_stm).contains(&format!("/Prev {stm_off}")));
    }
}
