use std::collections::{HashMap, HashSet};

use crate::xhtml::{HrefTarget, XmlToken, attr_val, collapse_html_ws, decode_entities_full, local_tag_name, resolve_zip_href, tokenize_xml};
use crate::zip_read::ZipArchive;

const FONT_OBFUSCATION_ALGS: [&str; 2] = [
    "http://www.idpf.org/2008/embedding",
    "http://ns.adobe.com/pdf/enc#RC",
];

/// Book-level Dublin Core metadata from the OPF package document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EpubMetadata {
    pub title: String,
    pub author: String,
    pub language: String,
}

/// One manifest entry from the OPF `<manifest>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestItem {
    pub id: String,
    pub href: String,
    pub media_type: String,
    pub properties: Vec<String>,
}

/// One resolved reading-order chapter in the EPUB spine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpineItem {
    pub idref: String,
    pub href: String,
    pub media_type: String,
    pub linear: bool,
}

/// One nested Table of Contents node parsed from EPUB 3 NAV or EPUB 2 NCX.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TocItem {
    pub title: String,
    pub href: String,
    pub fragment: Option<String>,
    pub children: Vec<TocItem>,
}

/// Complete parsed EPUB package index (kept compactly in memory without parsed chapter blocks).
#[derive(Clone, Debug)]
pub struct EpubPackage {
    pub metadata: EpubMetadata,
    pub spine: Vec<SpineItem>,
    pub toc: Vec<TocItem>,
}

/// Load container, check DRM, parse OPF, parse TOC (NAV or NCX), and filter spine items.
pub fn load_epub_package(zip: &ZipArchive) -> Result<EpubPackage, String> {
    if zip.contains("META-INF/encryption.xml") {
        let enc_xml = zip.read_entry_text("META-INF/encryption.xml")?;
        check_encryption_xml(&enc_xml)?;
    }
    let container_xml = zip.read_entry_text("META-INF/container.xml")?;
    let opf_path = parse_container_xml(&container_xml)?;
    let opf_xml = zip.read_entry_text(&opf_path)?;
    let raw = parse_opf_xml(&opf_xml, &opf_path)?;

    let toc = load_toc(zip, &raw)?;
    let mut toc_hrefs = HashSet::new();
    collect_toc_hrefs(&toc, &mut toc_hrefs, 0);

    let mut spine = Vec::with_capacity(raw.raw_spine.len());
    for (idref, linear) in raw.raw_spine {
        let Some(item) = raw.manifest.get(&idref) else { continue };
        if !linear && !toc_hrefs.contains(&item.href) {
            continue;
        }
        spine.push(SpineItem {
            idref,
            href: item.href.clone(),
            media_type: item.media_type.clone(),
            linear,
        });
    }
    if spine.is_empty() {
        return Err("EPUB contains no readable chapters in spine.".to_string());
    }

    Ok(EpubPackage {
        metadata: raw.metadata,
        spine,
        toc,
    })
}

/// Refuse any EPUB whose `encryption.xml` specifies encryption beyond font obfuscation.
pub fn check_encryption_xml(xml: &str) -> Result<(), String> {
    let mut in_enc_data = false;
    let mut saw_allowed_alg = false;
    for tok in tokenize_xml(xml) {
        match tok {
            XmlToken::StartTag { name, attrs, self_closing } => {
                let loc = local_tag_name(&name).to_ascii_lowercase();
                if loc == "encrypteddata" {
                    in_enc_data = !self_closing;
                    saw_allowed_alg = false;
                    if self_closing {
                        return Err("This book is protected (DRM) and cannot be opened.".to_string());
                    }
                } else if loc == "encryptionmethod" {
                    let alg = attr_val(&attrs, "algorithm").unwrap_or("");
                    if FONT_OBFUSCATION_ALGS.contains(&alg) {
                        saw_allowed_alg = true;
                    } else {
                        return Err("This book is protected (DRM) and cannot be opened.".to_string());
                    }
                }
            }
            XmlToken::EndTag { name } if local_tag_name(&name).eq_ignore_ascii_case("encrypteddata") => {
                if in_enc_data && !saw_allowed_alg {
                    return Err("This book is protected (DRM) and cannot be opened.".to_string());
                }
                in_enc_data = false;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Parse `META-INF/container.xml` to find the root OPF entry path.
pub fn parse_container_xml(xml: &str) -> Result<String, String> {
    for tok in tokenize_xml(xml) {
        if let XmlToken::StartTag { name, attrs, .. } = tok {
            if local_tag_name(&name).eq_ignore_ascii_case("rootfile") {
                if let Some(fp) = attr_val(&attrs, "full-path") {
                    let clean = fp.trim().trim_start_matches('/');
                    if !clean.is_empty() {
                        return Ok(clean.to_string());
                    }
                }
            }
        }
    }
    Err("Missing rootfile in META-INF/container.xml.".to_string())
}

struct RawOpf {
    metadata: EpubMetadata,
    manifest: HashMap<String, ManifestItem>,
    raw_spine: Vec<(String, bool)>,
    spine_toc_id: Option<String>,
}

fn parse_opf_xml(opf_xml: &str, opf_path: &str) -> Result<RawOpf, String> {
    let mut metadata = EpubMetadata::default();
    let mut manifest = HashMap::new();
    let mut raw_spine = Vec::new();
    let mut spine_toc_id = None;
    let mut capture: Option<&'static str> = None;
    let mut cap_buf = String::new();

    for tok in tokenize_xml(opf_xml) {
        match tok {
            XmlToken::StartTag { name, attrs, self_closing } => {
                let loc = local_tag_name(&name).to_ascii_lowercase();
                match loc.as_str() {
                    "title" if !self_closing && metadata.title.is_empty() => {
                        capture = Some("title");
                        cap_buf.clear();
                    }
                    "creator" if !self_closing && metadata.author.is_empty() => {
                        capture = Some("creator");
                        cap_buf.clear();
                    }
                    "language" if !self_closing && metadata.language.is_empty() => {
                        capture = Some("language");
                        cap_buf.clear();
                    }
                    "item" => {
                        let id = attr_val(&attrs, "id").unwrap_or("").to_string();
                        let raw_href = attr_val(&attrs, "href").unwrap_or("");
                        let mt = attr_val(&attrs, "media-type").unwrap_or("").to_string();
                        let props: Vec<String> = attr_val(&attrs, "properties")
                            .unwrap_or("")
                            .split_whitespace()
                            .map(|p| p.to_ascii_lowercase())
                            .collect();
                        if let HrefTarget::Zip { entry, .. } = resolve_zip_href(opf_path, raw_href) {
                            if !id.is_empty() {
                                manifest.insert(id.clone(), ManifestItem { id, href: entry, media_type: mt, properties: props });
                            }
                        }
                    }
                    "spine" => {
                        spine_toc_id = attr_val(&attrs, "toc").map(str::to_string);
                    }
                    "itemref" => {
                        if let Some(idref) = attr_val(&attrs, "idref") {
                            let linear = !attr_val(&attrs, "linear").is_some_and(|v| v.eq_ignore_ascii_case("no"));
                            raw_spine.push((idref.to_string(), linear));
                        }
                    }
                    _ => {}
                }
            }
            XmlToken::Text(t) => {
                if capture.is_some() {
                    cap_buf.push_str(&decode_entities_full(&t));
                }
            }
            XmlToken::EndTag { name } => {
                let loc = local_tag_name(&name).to_ascii_lowercase();
                if let Some(field) = capture.take() {
                    let val = collapse_html_ws(&cap_buf).trim().to_string();
                    match field {
                        "title" if loc == "title" => metadata.title = val,
                        "creator" if loc == "creator" => metadata.author = val,
                        "language" if loc == "language" => metadata.language = val,
                        _ => capture = Some(field),
                    }
                }
            }
        }
    }
    Ok(RawOpf { metadata, manifest, raw_spine, spine_toc_id })
}

fn load_toc(zip: &ZipArchive, opf: &RawOpf) -> Result<Vec<TocItem>, String> {
    if let Some(nav_item) = opf.manifest.values().find(|m| m.properties.iter().any(|p| p == "nav")) {
        if let Ok(nav_xml) = zip.read_entry_text(&nav_item.href) {
            let items = parse_epub3_nav(&nav_xml, &nav_item.href);
            if !items.is_empty() {
                return Ok(items);
            }
        }
    }
    let ncx_item = opf
        .spine_toc_id
        .as_deref()
        .and_then(|id| opf.manifest.get(id))
        .or_else(|| opf.manifest.values().find(|m| m.media_type == "application/x-dtbncx+xml"));
    if let Some(ncx) = ncx_item {
        if let Ok(ncx_xml) = zip.read_entry_text(&ncx.href) {
            return Ok(parse_epub2_ncx(&ncx_xml, &ncx.href));
        }
    }
    Ok(Vec::new())
}

/// Parse EPUB 3 `<nav epub:type="toc">` nested `<ol>/<li>/<a>` hierarchy.
pub fn parse_epub3_nav(nav_xml: &str, nav_path: &str) -> Vec<TocItem> {
    let tokens = tokenize_xml(nav_xml);
    let mut in_toc_nav = false;
    let mut nav_depth = 0usize;
    let mut li_stack: Vec<TocItem> = Vec::new();
    let mut root = Vec::new();
    let mut in_a = false;
    let mut a_text = String::new();
    let mut a_href = String::new();

    for tok in tokens {
        match tok {
            XmlToken::StartTag { name, attrs, self_closing } => {
                let loc = local_tag_name(&name).to_ascii_lowercase();
                if loc == "nav" {
                    let is_toc = attrs.iter().any(|(k, v)| {
                        local_tag_name(k) == "type" && v.split_whitespace().any(|t| t.eq_ignore_ascii_case("toc"))
                    });
                    if is_toc && !in_toc_nav && !self_closing {
                        in_toc_nav = true;
                        nav_depth = 1;
                    } else if in_toc_nav && !self_closing {
                        nav_depth += 1;
                    }
                    continue;
                }
                if !in_toc_nav {
                    continue;
                }
                if loc == "li" && !self_closing && li_stack.len() < crate::safe_alloc::MAX_RECURSION_DEPTH {
                    li_stack.push(TocItem { title: String::new(), href: String::new(), fragment: None, children: Vec::new() });
                } else if loc == "a" && !li_stack.is_empty() {
                    a_href = attr_val(&attrs, "href").unwrap_or("").to_string();
                    a_text.clear();
                    in_a = !self_closing;
                }
            }
            XmlToken::Text(t) if in_toc_nav && in_a => {
                a_text.push_str(&decode_entities_full(&t));
            }
            XmlToken::EndTag { name } if in_toc_nav => {
                let loc = local_tag_name(&name).to_ascii_lowercase();
                if loc == "nav" {
                    nav_depth = nav_depth.saturating_sub(1);
                    if nav_depth == 0 {
                        break;
                    }
                } else if loc == "a" && in_a {
                    in_a = false;
                    if let Some(cur) = li_stack.last_mut() {
                        if cur.title.is_empty() {
                            cur.title = collapse_html_ws(&a_text).trim().to_string();
                            if let HrefTarget::Zip { entry, fragment } = resolve_zip_href(nav_path, &a_href) {
                                cur.href = entry;
                                cur.fragment = fragment;
                            }
                        }
                    }
                } else if loc == "li" {
                    if let Some(done) = li_stack.pop() {
                        if !done.title.is_empty() {
                            if let Some(parent) = li_stack.last_mut() {
                                parent.children.push(done);
                            } else {
                                root.push(done);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    root
}

/// Parse EPUB 2 `.ncx` `<navMap>/<navPoint>` hierarchy.
pub fn parse_epub2_ncx(ncx_xml: &str, ncx_path: &str) -> Vec<TocItem> {
    let mut stack: Vec<TocItem> = Vec::new();
    let mut root = Vec::new();
    let mut in_text = false;
    let mut label_buf = String::new();

    for tok in tokenize_xml(ncx_xml) {
        match tok {
            XmlToken::StartTag { name, attrs, self_closing } => {
                let loc = local_tag_name(&name).to_ascii_lowercase();
                if loc == "navpoint" && !self_closing && stack.len() < crate::safe_alloc::MAX_RECURSION_DEPTH {
                    stack.push(TocItem { title: String::new(), href: String::new(), fragment: None, children: Vec::new() });
                } else if loc == "text" && !stack.is_empty() && !self_closing {
                    label_buf.clear();
                    in_text = true;
                } else if loc == "content" {
                    if let (Some(src), Some(cur)) = (attr_val(&attrs, "src"), stack.last_mut()) {
                        if cur.href.is_empty() {
                            if let HrefTarget::Zip { entry, fragment } = resolve_zip_href(ncx_path, src) {
                                cur.href = entry;
                                cur.fragment = fragment;
                            }
                        }
                    }
                }
            }
            XmlToken::Text(t) if in_text => {
                label_buf.push_str(&decode_entities_full(&t));
            }
            XmlToken::EndTag { name } => {
                let loc = local_tag_name(&name).to_ascii_lowercase();
                if loc == "text" && in_text {
                    in_text = false;
                    if let Some(cur) = stack.last_mut() {
                        if cur.title.is_empty() {
                            cur.title = collapse_html_ws(&label_buf).trim().to_string();
                        }
                    }
                } else if loc == "navpoint" {
                    if let Some(done) = stack.pop() {
                        if !done.title.is_empty() {
                            if let Some(parent) = stack.last_mut() {
                                parent.children.push(done);
                            } else {
                                root.push(done);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    root
}

fn collect_toc_hrefs(items: &[TocItem], out: &mut HashSet<String>, depth: usize) {
    if depth >= crate::safe_alloc::MAX_RECURSION_DEPTH {
        return;
    }
    for it in items {
        if !it.href.is_empty() {
            out.insert(it.href.clone());
        }
        collect_toc_hrefs(&it.children, out, depth + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zip_read::test_zip_builder::build_zip;

    #[test]
    fn parses_container_opf_nav_ncx_linear_spine_and_drm_check() {
        assert!(check_encryption_xml(
            "<encryption><EncryptedData><EncryptionMethod Algorithm=\"http://www.idpf.org/2008/embedding\"/></EncryptedData></encryption>"
        ).is_ok());
        assert!(check_encryption_xml(
            "<encryption><EncryptedData><EncryptionMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#aes128-cbc\"/></EncryptedData></encryption>"
        ).is_err());

        let container = r#"<?xml version="1.0"?><container version="1.0"><rootfiles><rootfile full-path="OPS/package.opf"/></rootfiles></container>"#;
        let opf = r#"<package version="3.0">
            <metadata><dc:title>My Book</dc:title><dc:creator>Author</dc:creator><dc:language>en</dc:language></metadata>
            <manifest>
              <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
              <item id="ch1" href="Text/ch1.xhtml" media-type="application/xhtml+xml"/>
              <item id="appx" href="Text/appx.xhtml" media-type="application/xhtml+xml"/>
              <item id="hidden" href="Text/hidden.xhtml" media-type="application/xhtml+xml"/>
            </manifest>
            <spine>
              <itemref idref="ch1"/>
              <itemref idref="appx" linear="no"/>
              <itemref idref="hidden" linear="no"/>
            </spine>
        </package>"#;
        let nav = r#"<html><body><nav epub:type="toc"><ol>
            <li><a href="Text/ch1.xhtml">Chapter 1</a><ol><li><a href="Text/appx.xhtml#s1">Appendix</a></li></ol></li>
        </ol></nav></body></html>"#;

        let zbytes = build_zip(&[
            ("mimetype", b"application/epub+zip", false, false),
            ("META-INF/container.xml", container.as_bytes(), true, false),
            ("OPS/package.opf", opf.as_bytes(), true, false),
            ("OPS/nav.xhtml", nav.as_bytes(), true, false),
        ]);
        let zip = ZipArchive::from_bytes(zbytes).unwrap();
        let pkg = load_epub_package(&zip).unwrap();
        assert_eq!(pkg.metadata.title, "My Book");
        assert_eq!(pkg.spine.len(), 2); // appx kept (in TOC), hidden skipped (linear="no" & not in TOC)
        assert_eq!(pkg.toc.len(), 1);
        assert_eq!(pkg.toc[0].children[0].fragment.as_deref(), Some("s1"));

        let ncx = r#"<ncx><navMap><navPoint id="n1"><navLabel><text>Part One</text></navLabel><content src="Text/ch1.xhtml#p1"/></navPoint></navMap></ncx>"#;
        let ncx_toc = parse_epub2_ncx(ncx, "OPS/toc.ncx");
        assert_eq!(ncx_toc[0].title, "Part One");
        assert_eq!(ncx_toc[0].href, "OPS/Text/ch1.xhtml");
        assert_eq!(ncx_toc[0].fragment.as_deref(), Some("p1"));
    }
}
