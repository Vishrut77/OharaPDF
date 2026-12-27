use std::path::Path;

use crate::document::Document;
use crate::epub_doc::EpubDocument;
use crate::flow_doc::FlowDocument;
use crate::flow_layout::TextViewSettings;

/// Check whether `path` has a MOBI e-book extension (`.mobi`, `.prc`, `.azw`).
pub fn is_mobi_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            e.eq_ignore_ascii_case("mobi")
                || e.eq_ignore_ascii_case("prc")
                || e.eq_ignore_ascii_case("azw")
        })
}

/// Open a MOBI e-book through the rich `EpubDocument` engine by wrapping its HTML
/// content and extracted heading outline into an in-memory EPUB container.
pub fn open_mobi(path: &Path, settings: TextViewSettings) -> Result<Box<dyn Document + Send>, String> {
    let (header_title, raw_html, images, cover_recindex) = read_mobi_content(path)?;
    let title = if header_title.trim().is_empty() {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("MOBI Book")
            .to_string()
    } else {
        header_title
    };
    let (body_html, toc_items) = prepare_html_and_toc(&raw_html);
    let body_html = rewrite_mobi_attrs_and_images(&body_html, &images);
    let body_html = normalize_void_tags(&body_html);

    let raw_chapters = split_on_pagebreaks(&body_html);
    let mut chapters: Vec<(String, String)> = Vec::with_capacity(raw_chapters.len() + 1);
    if let Some(c_idx) = cover_recindex {
        if let Some((_, ext, _, _)) = images.iter().find(|(i, _, _, _)| *i == c_idx) {
            let cover_xhtml = format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
                 <html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{}</title></head>\n\
                 <body><p style=\"text-align:center;\"><img src=\"images/img_{c_idx}.{ext}\" alt=\"Cover\"/></p></body></html>",
                xml_escape(&title)
            );
            chapters.push(("cover.xhtml".to_string(), cover_xhtml));
        }
    }
    for (i, ch_body) in raw_chapters.into_iter().enumerate() {
        let trimmed = ch_body.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ch_file = format!("ch_{}.xhtml", i + 1);
        let xhtml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{}</title></head>\n\
             <body>\n{}\n</body></html>",
            xml_escape(&title),
            trimmed
        );
        chapters.push((ch_file, xhtml));
    }
    if chapters.is_empty() {
        chapters.push((
            "ch_1.xhtml".to_string(),
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
                 <html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{}</title></head>\n\
                 <body><p>{}</p></body></html>",
                xml_escape(&title),
                xml_escape(&title)
            ),
        ));
    }

    let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

    let mut ch_manifest = String::new();
    let mut ch_spine = String::new();
    for (i, (ch_file, _)) in chapters.iter().enumerate() {
        let id = format!("ch{}", i + 1);
        ch_manifest.push_str(&format!(
            "           <item id=\"{id}\" href=\"{ch_file}\" media-type=\"application/xhtml+xml\"/>\n"
        ));
        ch_spine.push_str(&format!("           <itemref idref=\"{id}\"/>\n"));
    }

    let mut img_manifest = String::new();
    for (rec_idx, ext, mime, _) in &images {
        img_manifest.push_str(&format!(
            "           <item id=\"img{rec_idx}\" href=\"images/img_{rec_idx}.{ext}\" media-type=\"{mime}\"/>\n"
        ));
    }

    let opf = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <package xmlns=\"http://www.idpf.org/2007/opf\" version=\"2.0\" unique-identifier=\"id\">\n\
         <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
           <dc:title>{}</dc:title>\n\
           <dc:language>en</dc:language>\n\
         </metadata>\n\
         <manifest>\n\
           <item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>\n\
{}\
{}\
         </manifest>\n\
         <spine toc=\"ncx\">\n\
{}\
         </spine>\n\
         </package>",
        xml_escape(&title),
        ch_manifest,
        img_manifest,
        ch_spine
    );

    let mut nav_points = String::new();
    for (idx, (id, label)) in toc_items.iter().enumerate() {
        let needle = format!("id=\"{id}\"");
        let ch_file = chapters
            .iter()
            .find(|(_, content)| content.contains(&needle))
            .map_or(chapters[0].0.as_str(), |(f, _)| f.as_str());
        nav_points.push_str(&format!(
            "<navPoint id=\"np{n}\" playOrder=\"{n}\"><navLabel><text>{}</text></navLabel><content src=\"{ch_file}#{}\"/></navPoint>\n",
            xml_escape(label),
            xml_escape(id),
            n = idx + 1
        ));
    }
    if nav_points.is_empty() {
        nav_points.push_str(&format!(
            "<navPoint id=\"np1\" playOrder=\"1\"><navLabel><text>{}</text></navLabel><content src=\"{}\"/></navPoint>\n",
            xml_escape(&title),
            chapters[0].0
        ));
    }

    let ncx = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n\
         <head><meta name=\"dtb:uid\" content=\"mobi\"/></head>\n\
         <docTitle><text>{}</text></docTitle>\n\
         <navMap>\n{}</navMap></ncx>",
        xml_escape(&title),
        nav_points
    );

    let mut zip_entries: Vec<(String, &[u8])> = vec![
        ("mimetype".to_string(), b"application/epub+zip"),
        ("META-INF/container.xml".to_string(), container_xml.as_bytes()),
        ("OEBPS/content.opf".to_string(), opf.as_bytes()),
        ("OEBPS/toc.ncx".to_string(), ncx.as_bytes()),
    ];
    for (ch_file, content) in &chapters {
        zip_entries.push((format!("OEBPS/{ch_file}"), content.as_bytes()));
    }
    for (rec_idx, ext, _, data) in &images {
        zip_entries.push((format!("OEBPS/images/img_{rec_idx}.{ext}"), data.as_slice()));
    }
    let zip_refs: Vec<(&str, &[u8])> = zip_entries.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let epub_bytes = build_stored_zip(&zip_refs);

    if let Ok(doc) = EpubDocument::open_bytes(epub_bytes, settings) {
        let has_content = doc.page_count() > 0
            && (0..doc.page_count().min(5))
                .any(|p| doc.page_text(p).is_ok_and(|t| !t.chars.is_empty()));
        if has_content {
            return Ok(Box::new(doc));
        }
    }
    let plain = html_to_plain_text(&raw_html);
    let content = if plain.trim().is_empty() {
        "(This MOBI file contains no readable text.)".to_string()
    } else {
        plain
    };
    Ok(Box::new(FlowDocument::open_text_from_string(&content, settings)?))
}

fn html_to_plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut last_nl = true;
    for ch in html.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                if !last_nl {
                    out.push('\n');
                    last_nl = true;
                }
            } else {
                out.push(ch);
                last_nl = false;
            }
        }
    }
    out
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Extract the `<body>` fragment (if present) and inject anchor IDs on `<h1>`–`<h3>` for TOC bookmarks.
fn prepare_html_and_toc(raw_html: &str) -> (String, Vec<(String, String)>) {
    let lower = raw_html.to_ascii_lowercase();
    let body = if let Some(b_start) = lower.find("<body") {
        let after = raw_html[b_start..].find('>').map_or(b_start, |i| b_start + i + 1);
        let b_end = lower[after..].find("</body>").map_or(raw_html.len(), |i| after + i);
        &raw_html[after..b_end]
    } else {
        raw_html
    };

    let mut out = String::with_capacity(body.len() + 256);
    let mut toc = Vec::new();
    let mut rest = body;
    let mut h_idx = 0usize;

    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after_lt = &rest[pos + 1..];
        let lower_after = after_lt.to_ascii_lowercase();
        let is_h = (lower_after.starts_with("h1")
            || lower_after.starts_with("h2")
            || lower_after.starts_with("h3"))
            && after_lt
                .as_bytes()
                .get(2)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
        if is_h {
            if let Some(gt) = after_lt.find('>') {
                let tag_name = &after_lt[..2];
                let attrs = &after_lt[2..gt];
                let after_tag = &after_lt[gt + 1..];
                let close_pat = format!("</{}", tag_name.to_ascii_lowercase());
                let lower_after_tag = after_tag.to_ascii_lowercase();
                if let Some(close_pos) = lower_after_tag.find(&close_pat) {
                    let inner = &after_tag[..close_pos];
                    let label = strip_tags(inner).trim().to_string();
                    if !label.is_empty() && toc.len() < 500 {
                        h_idx += 1;
                        let id = format!("mobi_h{h_idx}");
                        out.push('<');
                        out.push_str(tag_name);
                        out.push_str(&format!(" id=\"{id}\""));
                        out.push_str(attrs);
                        out.push('>');
                        toc.push((id, label));
                        rest = after_tag;
                        continue;
                    }
                }
            }
        }
        out.push('<');
        rest = after_lt;
    }
    out.push_str(rest);
    (out, toc)
}

fn split_on_pagebreaks(html: &str) -> Vec<&str> {
    let lower = html.to_ascii_lowercase();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<mbp:pagebreak") {
        let hit = pos + rel;
        parts.push(&html[start..hit]);
        if let Some(gt) = lower[hit..].find('>') {
            let end = hit + gt + 1;
            start = end;
            pos = end;
        } else {
            start = html.len();
            break;
        }
    }
    if start < html.len() {
        parts.push(&html[start..]);
    }
    parts
}

fn normalize_void_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 256);
    let mut rest = html;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after_lt = &rest[pos + 1..];
        let Some(gt) = after_lt.find('>') else {
            out.push_str(rest);
            return out;
        };
        let inside = &after_lt[..gt];
        let lower = inside.trim_start().to_ascii_lowercase();
        let name = lower.split_whitespace().next().unwrap_or("");
        let is_void = matches!(
            name,
            "br" | "hr" | "img" | "meta" | "link" | "input" | "mbp:pagebreak"
        );
        if is_void && !inside.trim_end().ends_with('/') {
            out.push('<');
            out.push_str(inside.trim_end());
            out.push_str("/>");
        } else {
            out.push('<');
            out.push_str(inside);
            out.push('>');
        }
        rest = &after_lt[gt + 1..];
    }
    out.push_str(rest);
    out
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
    }
    out
}

/// Minimal uncompressed (method 0 / STORE) ZIP builder for in-memory EPUB containers.
fn build_stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut central = Vec::new();

    for (name, data) in files {
        let offset = buf.len() as u32;
        let name_b = name.as_bytes();
        let crc = crc32(data);
        let size = data.len() as u32;

        // Local file header
        buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
        buf.extend_from_slice(&0u16.to_le_bytes()); // flags
        buf.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod time
        buf.extend_from_slice(&0u16.to_le_bytes()); // mod date
        buf.extend_from_slice(&crc.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes()); // extra len
        buf.extend_from_slice(name_b);
        buf.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }

    let cd_offset = buf.len() as u32;
    let cd_size = central.len() as u32;
    buf.extend_from_slice(&central);

    // End of central directory
    buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // disk
    buf.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
    buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
    buf.extend_from_slice(&cd_size.to_le_bytes());
    buf.extend_from_slice(&cd_offset.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // comment len

    buf
}

type MobiImage = (usize, &'static str, &'static str, Vec<u8>);

fn detect_mobi_image_mime(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(("png", "image/png"))
    } else if bytes.starts_with(b"GIF8") {
        Some(("gif", "image/gif"))
    } else if bytes.starts_with(b"BM") {
        Some(("bmp", "image/bmp"))
    } else {
        None
    }
}

fn extract_attr_value(tag_inside: &str, attr_name: &str) -> Option<String> {
    let lower = tag_inside.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let pos = lower.find(&needle)?;
    let after = tag_inside[pos + needle.len()..].trim_start();
    if let Some(rest) = after.strip_prefix('"') {
        rest.find('"').map(|end| rest[..end].to_string())
    } else if let Some(rest) = after.strip_prefix('\'') {
        rest.find('\'').map(|end| rest[..end].to_string())
    } else {
        let end = after.find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(after.len());
        Some(after[..end].to_string())
    }
}

/// Rewrite legacy MOBI attributes (`recindex`, `align`, `width` indent on `<p>`)
/// into EPUB-compatible `src` and inline CSS `style` attributes.
fn rewrite_mobi_attrs_and_images(html: &str, images: &[MobiImage]) -> String {
    let mut out = String::with_capacity(html.len() + 1024);
    let mut rest = html;
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after_lt = &rest[pos + 1..];
        let Some(gt) = after_lt.find('>') else {
            out.push_str(rest);
            return out;
        };
        let inside = &after_lt[..gt];
        let trimmed = inside.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        let name = lower.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let self_close = trimmed.trim_end().ends_with('/');
        let mut extra = String::new();
        let mut css = String::new();

        if name == "img" {
            if let Some(rec_str) = extract_attr_value(trimmed, "recindex") {
                if let Ok(rec_idx) = rec_str.trim().parse::<usize>() {
                    if let Some((_, ext, _, _)) = images.iter().find(|(i, _, _, _)| *i == rec_idx) {
                        extra.push_str(&format!(" src=\"images/img_{rec_idx}.{ext}\""));
                    }
                }
            }
        }
        if matches!(name, "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th") {
            if let Some(align) = extract_attr_value(trimmed, "align") {
                let a = align.trim().to_ascii_lowercase();
                if matches!(a.as_str(), "center" | "justify" | "left" | "right") {
                    css.push_str(&format!("text-align:{a};"));
                }
            }
            if name == "p" {
                if let Some(w) = extract_attr_value(trimmed, "width") {
                    let wt = w.trim();
                    if !wt.is_empty() && wt != "0" && wt != "0pt" && wt != "0em" && !wt.starts_with('-') {
                        let val = if wt.chars().all(|c| c.is_ascii_digit() || c == '.') {
                            format!("{wt}px")
                        } else {
                            wt.to_string()
                        };
                        css.push_str(&format!("text-indent:{val};"));
                    }
                }
            }
        }

        if extra.is_empty() && css.is_empty() {
            out.push('<');
            out.push_str(inside);
            out.push('>');
        } else {
            let core = if self_close {
                trimmed.trim_end().strip_suffix('/').unwrap_or(trimmed).trim_end()
            } else {
                trimmed
            };
            out.push('<');
            out.push_str(core);
            out.push_str(&extra);
            if !css.is_empty() {
                out.push_str(&format!(" style=\"{css}\""));
            }
            if self_close {
                out.push_str("/>");
            } else {
                out.push('>');
            }
        }
        rest = &after_lt[gt + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_exth_cover_offset(rec0: &[u8]) -> Option<usize> {
    if rec0.len() < 132 || &rec0[16..20] != b"MOBI" {
        return None;
    }
    let hlen = u32::from_be_bytes([rec0[20], rec0[21], rec0[22], rec0[23]]) as usize;
    let exth_flags = u32::from_be_bytes([rec0[128], rec0[129], rec0[130], rec0[131]]);
    if exth_flags & 0x40 == 0 {
        return None;
    }
    let p = 16usize.checked_add(hlen)?;
    if rec0.get(p..p + 4)? != b"EXTH" || rec0.len() < p + 12 {
        return None;
    }
    let count = u32::from_be_bytes([rec0[p + 8], rec0[p + 9], rec0[p + 10], rec0[p + 11]]) as usize;
    let mut q = p + 12;
    for _ in 0..count {
        if q + 8 > rec0.len() {
            break;
        }
        let rtype = u32::from_be_bytes([rec0[q], rec0[q + 1], rec0[q + 2], rec0[q + 3]]);
        let rlen = u32::from_be_bytes([rec0[q + 4], rec0[q + 5], rec0[q + 6], rec0[q + 7]]) as usize;
        if rlen < 8 || q + rlen > rec0.len() {
            break;
        }
        if rtype == 201 && rlen >= 12 {
            let off = u32::from_be_bytes([rec0[q + 8], rec0[q + 9], rec0[q + 10], rec0[q + 11]]) as usize;
            return Some(off + 1);
        }
        q += rlen;
    }
    None
}

fn read_mobi_content(path: &Path) -> Result<(String, String, Vec<MobiImage>, Option<usize>), String> {
    let data = std::fs::read(path).map_err(|e| format!("Failed to read MOBI: {e}"))?;
    if data.len() < 78 {
        return Err("MOBI file too small.".to_string());
    }
    let num_records = u16::from_be_bytes([data[76], data[77]]) as usize;
    if num_records < 2 || 78 + num_records * 8 > data.len() {
        return Err("Invalid PDB record table.".to_string());
    }
    let mut offsets = Vec::with_capacity(num_records + 1);
    for i in 0..num_records {
        let p = 78 + i * 8;
        let off = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
        offsets.push(off);
    }
    offsets.push(data.len());

    let rec0 = data.get(offsets[0]..offsets[1]).ok_or("Invalid record 0.")?;
    if rec0.len() < 16 {
        return Err("Record 0 too small.".to_string());
    }
    let compression = u16::from_be_bytes([rec0[0], rec0[1]]);
    if compression != 1 && compression != 2 {
        return Err(format!("Unsupported MOBI compression: {compression}"));
    }
    let text_count = (u16::from_be_bytes([rec0[8], rec0[9]]) as usize).min(num_records - 1);
    let extra_flags = if rec0.len() >= 244 && &rec0[16..20] == b"MOBI" {
        u16::from_be_bytes([rec0[242], rec0[243]])
    } else {
        0
    };

    let header_title = if rec0.len() >= 92 && &rec0[16..20] == b"MOBI" {
        let name_off = u32::from_be_bytes([rec0[84], rec0[85], rec0[86], rec0[87]]) as usize;
        let name_len = u32::from_be_bytes([rec0[88], rec0[89], rec0[90], rec0[91]]) as usize;
        rec0.get(name_off..name_off.saturating_add(name_len))
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let first_image_idx = if rec0.len() >= 112 && &rec0[16..20] == b"MOBI" {
        u32::from_be_bytes([rec0[108], rec0[109], rec0[110], rec0[111]]) as usize
    } else {
        usize::MAX
    };

    let mut out = Vec::with_capacity(data.len().min(64 * 1024 * 1024));
    let mut rec_out = Vec::with_capacity(8192);
    for i in 1..=text_count {
        let mut rec = data.get(offsets[i]..offsets[i + 1]).ok_or("Invalid text record.")?;
        if extra_flags != 0 && !rec.is_empty() {
            let trim = mobi_trailing_bytes(rec, extra_flags);
            if trim < rec.len() {
                rec = &rec[..rec.len() - trim];
            }
        }
        if compression == 1 {
            out.extend_from_slice(rec);
        } else {
            rec_out.clear();
            palmdoc_decompress(rec, &mut rec_out);
            out.extend_from_slice(&rec_out);
        }
    }

    let mut images = Vec::new();
    if first_image_idx > text_count && first_image_idx < num_records {
        for r_idx in first_image_idx..num_records {
            if let Some(rec) = data.get(offsets[r_idx]..offsets[r_idx + 1]) {
                if let Some((ext, mime)) = detect_mobi_image_mime(rec) {
                    let recindex = (r_idx - first_image_idx) + 1;
                    let mut img_bytes = rec.to_vec();
                    if ext == "jpg" {
                        if let Some(eoi) = img_bytes.windows(2).rposition(|w| w == [0xFF, 0xD9]) {
                            img_bytes.truncate(eoi + 2);
                        }
                    }
                    images.push((recindex, ext, mime, img_bytes));
                }
            }
        }
    }

    let cover_recindex = parse_exth_cover_offset(rec0);

    Ok((header_title, String::from_utf8_lossy(&out).into_owned(), images, cover_recindex))
}

fn mobi_trailing_bytes(rec: &[u8], flags: u16) -> usize {
    let mut size = 0usize;
    let mut f = flags >> 1;
    while f != 0 {
        if f & 1 != 0 {
            if size >= rec.len() {
                return 0;
            }
            let entry_size = mobi_get_varlen_backward(rec, rec.len() - size);
            size = size.saturating_add(entry_size);
        }
        f >>= 1;
    }
    if flags & 1 != 0 && size < rec.len() {
        let b = rec[rec.len() - 1 - size];
        size = size.saturating_add((b & 0x03) as usize + 1);
    }
    size
}

fn mobi_get_varlen_backward(data: &[u8], end: usize) -> usize {
    let mut val = 0usize;
    let mut shift = 0u32;
    let mut i = end;
    while i > 0 {
        i -= 1;
        let b = data[i];
        val |= ((b & 0x7F) as usize) << shift;
        if b & 0x80 != 0 || shift >= 28 {
            break;
        }
        shift += 7;
    }
    val
}

fn palmdoc_decompress(src: &[u8], dst: &mut Vec<u8>) {
    let mut i = 0;
    while i < src.len() {
        let b = src[i];
        i += 1;
        match b {
            0x00 | 0x09..=0x7F => dst.push(b),
            0x01..=0x08 => {
                let n = b as usize;
                let end = (i + n).min(src.len());
                dst.extend_from_slice(&src[i..end]);
                i = end;
            }
            0x80..=0xBF => {
                if i >= src.len() {
                    break;
                }
                let next = src[i];
                i += 1;
                let pair = ((b as usize) << 8) | (next as usize);
                let dist = (pair >> 3) & 0x7FF;
                let len = (pair & 0x7) + 3;
                if dist == 0 || dist > dst.len() {
                    continue;
                }
                for _ in 0..len {
                    let idx = dst.len() - dist;
                    let ch = dst[idx];
                    dst.push(ch);
                }
            }
            0xC0..=0xFF => {
                dst.push(b' ');
                dst.push(b ^ 0x80);
            }
        }
    }
}

fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 16] = [
        0x0000_0000, 0x1DB7_1064, 0x3B6E_20C8, 0x26D9_30AC,
        0x76DC_4190, 0x6B6B_51F4, 0x4DB2_6158, 0x5005_713C,
        0xEDB8_8320, 0xF00F_9344, 0xD6D6_A3E8, 0xCB61_B38C,
        0x9B64_C2B0, 0x86D3_D2D4, 0xA00A_E278, 0xBDBD_F21C,
    ];
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc = TABLE[((crc ^ b as u32) & 0x0F) as usize] ^ (crc >> 4);
        crc = TABLE[((crc ^ (b as u32 >> 4)) & 0x0F) as usize] ^ (crc >> 4);
    }
    !crc
}
