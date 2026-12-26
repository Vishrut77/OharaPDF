use std::collections::HashSet;

use crate::dwrite_text::{self, TextHAlign, TextRunStyle};
use crate::epub_css::{ComputedCss, ElemMatch, Stylesheet, resolve_element_css};
use crate::flow_layout::{
    Block, BlockIndent, CONTENT_HEIGHT_PT, CONTENT_WIDTH_PT, DEFAULT_BODY_PT, DEFAULT_MONO_PT,
    Inline, ListMarker, TableAlign, TextViewSettings,
};
use crate::image_doc;

const COLOR_BODY: u32 = 0x001E_1E1E;
const COLOR_QUOTE: u32 = 0x0052_5252;
const COLOR_LINK: u32 = 0x0009_69DA;
const COLOR_CODE_TEXT: u32 = 0x0024_2424;
const COLOR_CODE_PILL: u32 = 0x00EE_EEF2;
const HEADING_SIZES: [f32; 6] = [24.0, 19.0, 16.0, 14.0, 12.0, 11.0];

/// Safe target classified from an EPUB hyperlink or asset `href`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HrefTarget {
    External(String),
    Zip { entry: String, fragment: Option<String> },
    Fragment(String),
    Blocked,
}

/// Token emitted by the tolerant XML/XHTML scanner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XmlToken {
    StartTag { name: String, attrs: Vec<(String, String)>, self_closing: bool },
    EndTag { name: String },
    Text(String),
}

/// Parsed blocks and anchor character offsets for one EPUB XHTML document.
pub struct ParsedChapter {
    pub blocks: Vec<Block>,
    pub anchor_chars: Vec<(String, u32)>,
}

/// Resolve an `href` inside the ZIP relative to `base_zip_path`, strictly rejecting unsafe URLs.
pub fn resolve_zip_href(base_zip_path: &str, raw_href: &str) -> HrefTarget {
    let s = raw_href.trim();
    if s.is_empty() || s.starts_with("//") {
        return HrefTarget::Blocked;
    }
    if let Some(frag) = s.strip_prefix('#') {
        let f = frag.trim();
        return if f.is_empty() { HrefTarget::Blocked } else { HrefTarget::Fragment(f.to_string()) };
    }
    if let Some(scheme) = extract_scheme(s) {
        return match scheme.as_str() {
            "http" | "https" if s[scheme.len()..].starts_with("://") => HrefTarget::External(s.to_string()),
            "mailto" if s.len() > "mailto:".len() => HrefTarget::External(s.to_string()),
            _ => HrefTarget::Blocked,
        };
    }
    let bytes = s.as_bytes();
    if (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || bytes[0] == b'/' || bytes[0] == b'\\' {
        return HrefTarget::Blocked;
    }
    let (path_part, frag_part) = match s.split_once('#') {
        Some((p, f)) => (p, Some(f).filter(|v| !v.is_empty()).map(str::to_string)),
        None => (s, None),
    };
    let clean_rel = path_part.split('?').next().unwrap_or("");
    let decoded = percent_decode(clean_rel);
    let base_dir = base_zip_path.rsplit_once('/').map_or("", |(d, _)| d);
    let resolved = join_zip_rel(base_dir, &decoded);
    if resolved.is_empty() {
        HrefTarget::Blocked
    } else {
        HrefTarget::Zip { entry: resolved, fragment: frag_part }
    }
}

fn extract_scheme(s: &str) -> Option<String> {
    let colon = s.find(':')?;
    let sep = s.find(['/', '\\', '?', '#']).unwrap_or(s.len());
    if colon == 0 || colon >= sep {
        return None;
    }
    let pref = &s[..colon];
    if pref.len() == 1 && pref.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    if pref.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some(pref.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hx = |c: u8| char::from(c).to_digit(16).map(|v| v as u8);
            if let (Some(h), Some(l)) = (hx(b[i + 1]), hx(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn join_zip_rel(base_dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|p| !p.is_empty()).collect()
    };
    for seg in rel.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => { parts.pop(); }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Return lowercased local name (stripping XML namespace prefix like `epub:` or `xlink:`).
pub fn local_tag_name(raw: &str) -> &str {
    raw.rsplit_once(':').map_or(raw, |(_, local)| local)
}

/// Look up an attribute by local name (`"href"` matches `"href"` or `"xlink:href"`).
pub fn attr_val<'a>(attrs: &'a [(String, String)], local_key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == local_key || local_tag_name(k) == local_key)
        .map(|(_, v)| v.as_str())
}

/// Tokenize XML / XHTML tolerantly, handling comments, CDATA, `<script>`/`<style>`, entities, and void tags.
pub fn tokenize_xml(input: &str) -> Vec<XmlToken> {
    let s = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut tokens = Vec::new();
    let mut pos = 0usize;

    while pos < s.len() {
        let rest = &s[pos..];
        let Some(lt_rel) = rest.find('<') else {
            push_decoded_text(&mut tokens, rest);
            break;
        };
        if lt_rel > 0 {
            push_decoded_text(&mut tokens, &rest[..lt_rel]);
        }
        pos += lt_rel;
        let tag_rest = &s[pos..];

        if let Some(after_cdata) = tag_rest.strip_prefix("<![CDATA[") {
            let end = after_cdata.find("]]>").unwrap_or(after_cdata.len());
            tokens.push(XmlToken::Text(after_cdata[..end].to_string()));
            pos += 9 + end + if after_cdata.len() > end { 3 } else { 0 };
            continue;
        }
        if let Some(after_comm) = tag_rest.strip_prefix("<!--") {
            let end = after_comm.find("-->").unwrap_or(after_comm.len());
            pos += 4 + end + if after_comm.len() > end { 3 } else { 0 };
            continue;
        }
        if tag_rest.starts_with("<?") {
            let end = tag_rest.find("?>").map_or(tag_rest.len(), |i| i + 2);
            pos += end;
            continue;
        }
        if tag_rest.starts_with("<!") {
            let end = tag_rest.find('>').map_or(tag_rest.len(), |i| i + 1);
            pos += end;
            continue;
        }

        let Some(gt_rel) = find_tag_close(tag_rest) else {
            push_decoded_text(&mut tokens, tag_rest);
            break;
        };
        let inside = tag_rest[1..gt_rel].trim();
        pos += gt_rel + 1;

        if inside.is_empty() {
            continue;
        }
        if let Some(end_name) = inside.strip_prefix('/') {
            let name = end_name.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
            if !name.is_empty() {
                tokens.push(XmlToken::EndTag { name });
            }
            continue;
        }

        let self_close_slash = inside.ends_with('/');
        let hdr = if self_close_slash { inside[..inside.len() - 1].trim_end() } else { inside };
        let (name, attrs) = parse_tag_attrs(hdr);
        if name.is_empty() {
            continue;
        }
        let local = local_tag_name(&name);
        let is_void = is_void_html_tag(local);
        let self_closing = self_close_slash || is_void;
        tokens.push(XmlToken::StartTag { name: name.clone(), attrs, self_closing });

        if !self_closing && matches!(local, "script" | "style") {
            let close_pat = format!("</{local}");
            let tail = &s[pos..];
            let end_idx = find_ascii_ci(tail, &close_pat);
            if let Some(ci) = end_idx {
                if ci > 0 {
                    tokens.push(XmlToken::Text(tail[..ci].to_string()));
                }
                let after = &tail[ci..];
                let gt_end = after.find('>').map_or(after.len(), |g| g + 1);
                pos += ci + gt_end;
                tokens.push(XmlToken::EndTag { name });
            } else {
                if !tail.is_empty() {
                    tokens.push(XmlToken::Text(tail.to_string()));
                }
                pos = s.len();
            }
        }
    }
    tokens
}

fn push_decoded_text(tokens: &mut Vec<XmlToken>, raw: &str) {
    let txt = decode_entities(raw);
    if !txt.is_empty() {
        tokens.push(XmlToken::Text(txt));
    }
}

fn find_tag_close(s: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, b) in s.bytes().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

fn is_void_html_tag(local: &str) -> bool {
    matches!(local, "br" | "hr" | "img" | "meta" | "link" | "input" | "wbr" | "col" | "source" | "area" | "base")
}

fn parse_tag_attrs(hdr: &str) -> (String, Vec<(String, String)>) {
    let mut name_end = 0;
    for (i, ch) in hdr.char_indices() {
        if ch.is_whitespace() {
            break;
        }
        name_end = i + ch.len_utf8();
    }
    let name = hdr[..name_end].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let mut rest = hdr[name_end..].trim_start();

    while !rest.is_empty() {
        let eq_or_ws = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
        let key = rest[..eq_or_ws].to_ascii_lowercase();
        rest = rest[eq_or_ws..].trim_start();
        if key.is_empty() {
            if rest.is_empty() { break; }
            rest = &rest[1..];
            continue;
        }
        if let Some(after_eq) = rest.strip_prefix('=') {
            let vrest = after_eq.trim_start();
            let (raw_val, rem) = if let Some(inner) = vrest.strip_prefix('"') {
                match inner.find('"') {
                    Some(q) => (&inner[..q], &inner[q + 1..]),
                    None => (inner, ""),
                }
            } else if let Some(inner) = vrest.strip_prefix('\'') {
                match inner.find('\'') {
                    Some(q) => (&inner[..q], &inner[q + 1..]),
                    None => (inner, ""),
                }
            } else {
                let end = vrest.find(char::is_whitespace).unwrap_or(vrest.len());
                (&vrest[..end], &vrest[end..])
            };
            attrs.push((key, decode_entities(raw_val)));
            rest = rem.trim_start();
        } else {
            attrs.push((key, String::new()));
        }
    }
    (name, attrs)
}

/// Decode common XML/HTML named entities and decimal/hex numeric references.
pub fn decode_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while let Some(amp_rel) = raw[i..].find('&') {
        out.push_str(&raw[i..i + amp_rel]);
        let start = i + amp_rel;
        let rest = &raw[start + 1..];
        let semi = rest.find(';').filter(|&pos| pos <= 12);
        if let Some(pos) = semi {
            if let Some(ch_str) = lookup_entity(&rest[..pos]) {
                out.push_str(ch_str);
                i = start + 1 + pos + 1;
                continue;
            }
        }
        out.push('&');
        i = start + 1;
    }
    out.push_str(&raw[i..]);
    out
}

fn lookup_entity(ent: &str) -> Option<&'static str> {
    if let Some(num) = ent.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        let mapped = match code {
            0x80 => '\u{20AC}',
            0x85 => '\u{2026}',
            0x91 => '\u{2018}',
            0x92 => '\u{2019}',
            0x93 => '\u{201C}',
            0x94 => '\u{201D}',
            0x96 => '\u{2013}',
            0x97 => '\u{2014}',
            c => char::from_u32(c)?,
        };
        // Encode dynamically into a thread-safe leaked-free helper? Return None here and handle numeric inline!
        let _ = mapped;
        return None;
    }
    Some(match ent {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "ndash" => "\u{2013}",
        "mdash" => "\u{2014}",
        "lsquo" => "\u{2018}",
        "rsquo" => "\u{2019}",
        "ldquo" => "\u{201C}",
        "rdquo" => "\u{201D}",
        "hellip" => "\u{2026}",
        "copy" => "\u{00A9}",
        "reg" => "\u{00AE}",
        "trade" => "\u{2122}",
        "times" => "\u{00D7}",
        "divide" => "\u{00F7}",
        "deg" => "\u{00B0}",
        "sect" => "\u{00A7}",
        "bull" => "\u{2022}",
        "middot" => "\u{00B7}",
        "laquo" => "\u{00AB}",
        "raquo" => "\u{00BB}",
        "shy" => "",
        "cent" => "\u{00A2}",
        "pound" => "\u{00A3}",
        "euro" => "\u{20AC}",
        "yen" => "\u{00A5}",
        "plusmn" => "\u{00B1}",
        "ne" => "\u{2260}",
        "le" => "\u{2264}",
        "ge" => "\u{2265}",
        "larr" => "\u{2190}",
        "rarr" => "\u{2192}",
        "uarr" => "\u{2191}",
        "darr" => "\u{2193}",
        "thinsp" => "\u{2009}",
        "ensp" => "\u{2002}",
        "emsp" => "\u{2003}",
        _ => return None,
    })
}

fn decode_numeric_entity(ent: &str) -> Option<char> {
    let num = ent.strip_prefix('#')?;
    let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        num.parse::<u32>().ok()?
    };
    match code {
        0x80 => Some('\u{20AC}'),
        0x85 => Some('\u{2026}'),
        0x91 => Some('\u{2018}'),
        0x92 => Some('\u{2019}'),
        0x93 => Some('\u{201C}'),
        0x94 => Some('\u{201D}'),
        0x96 => Some('\u{2013}'),
        0x97 => Some('\u{2014}'),
        0 => None,
        c => char::from_u32(c),
    }
}

/// Collapse HTML whitespace sequences (`\r`, `\n`, `\t`, `' '`) to single spaces.
pub fn collapse_html_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

// Note: decode_entities handles named + numeric entities seamlessly via decode_entities_full below:
pub fn decode_entities_full(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while let Some(amp_rel) = raw[i..].find('&') {
        out.push_str(&raw[i..i + amp_rel]);
        let start = i + amp_rel;
        let rest = &raw[start + 1..];
        let semi = rest.find(';').filter(|&pos| pos <= 12);
        if let Some(pos) = semi {
            let ent = &rest[..pos];
            if let Some(ch_str) = lookup_entity(ent) {
                out.push_str(ch_str);
                i = start + 1 + pos + 1;
                continue;
            }
            if let Some(ch) = decode_numeric_entity(ent) {
                out.push(ch);
                i = start + 1 + pos + 1;
                continue;
            }
        }
        out.push('&');
        i = start + 1;
    }
    out.push_str(&raw[i..]);
    out
}

// ---------------------------------------------------------------------------
// XHTML + CSS -> shared Block/Inline converter
// ---------------------------------------------------------------------------

struct DomFrame {
    tag: String,
    id: Option<String>,
    classes: Vec<String>,
    css: ComputedCss,
    display_none: bool,
    href: Option<String>,
    mono: bool,
    sup_sub: i8, // +1 = sup, -1 = sub
    pre: bool,
    quote: bool,
    dt: bool,
    dd: bool,
    figcaption: bool,
    heading_level: Option<u8>,
}

struct ListStackEntry {
    ordered: bool,
    next_num: u64,
    first_block: bool,
}

struct TableBuild {
    alignments: Vec<TableAlign>,
    headers: Vec<Vec<Inline>>,
    rows: Vec<Vec<Vec<Inline>>>,
    cur_row: Vec<Vec<Inline>>,
    cur_cell_is_head: bool,
    in_cell: bool,
    cell_inlines: Vec<Inline>,
}

/// Convert an XHTML spine chapter (plus linked stylesheets inside the zip) to `Block`s and anchors.
pub fn xhtml_to_chapter_blocks(
    html: &str,
    chapter_zip_path: &str,
    read_zip: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    settings: TextViewSettings,
) -> ParsedChapter {
    let fixed_tokens = fix_entities_on_tokens(tokenize_xml(html));
    let mut sheets = Vec::new();
    let mut seen_css = HashSet::new();
    collect_stylesheets(&fixed_tokens, chapter_zip_path, read_zip, &mut seen_css, &mut sheets);

    let mut conv = XhtmlConverter::new(chapter_zip_path, read_zip, settings, &sheets);
    conv.process(&fixed_tokens);
    conv.finish()
}

fn fix_entities_on_tokens(tokens: Vec<XmlToken>) -> Vec<XmlToken> {
    // decode_entities in tokenizer already uses lookup_entity; re-decode numeric via decode_entities_full if any missed:
    tokens
        .into_iter()
        .map(|t| match t {
            XmlToken::Text(s) => XmlToken::Text(decode_entities_full(&s)),
            XmlToken::StartTag { name, attrs, self_closing } => XmlToken::StartTag {
                name,
                attrs: attrs.into_iter().map(|(k, v)| (k, decode_entities_full(&v))).collect(),
                self_closing,
            },
            other => other,
        })
        .collect()
}

fn collect_stylesheets(
    tokens: &[XmlToken],
    chapter_zip_path: &str,
    read_zip: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Stylesheet>,
) {
    let mut in_style = false;
    let mut style_buf = String::new();
    for tok in tokens {
        match tok {
            XmlToken::StartTag { name, attrs, self_closing } => {
                let loc = local_tag_name(name);
                if loc == "link" {
                    let rel = attr_val(attrs, "rel").unwrap_or("").to_ascii_lowercase();
                    if rel.split_whitespace().any(|r| r == "stylesheet") {
                        if let Some(href) = attr_val(attrs, "href") {
                            if let HrefTarget::Zip { entry, .. } = resolve_zip_href(chapter_zip_path, href) {
                                if seen.insert(entry.clone()) {
                                    if let Ok(bytes) = read_zip(&entry) {
                                        if let Ok(css_str) = String::from_utf8(bytes) {
                                            out.push(Stylesheet::parse(&css_str));
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if loc == "style" && !*self_closing {
                    in_style = true;
                    style_buf.clear();
                }
            }
            XmlToken::Text(t) if in_style => style_buf.push_str(t),
            XmlToken::EndTag { name } if local_tag_name(name) == "style" => {
                if in_style {
                    out.push(Stylesheet::parse(&style_buf));
                    in_style = false;
                }
            }
            _ => {}
        }
    }
}

struct XhtmlConverter<'a> {
    chapter_zip_path: &'a str,
    read_zip: &'a dyn Fn(&str) -> Result<Vec<u8>, String>,
    settings: TextViewSettings,
    sheets: &'a [Stylesheet],
    stack: Vec<DomFrame>,
    lists: Vec<ListStackEntry>,
    blocks: Vec<Block>,
    anchor_chars: Vec<(String, u32)>,
    pending_inlines: Vec<Inline>,
    table: Option<TableBuild>,
    ignore_depth: u32,
    overflow_depth: usize,
    char_cursor: u32,
    saw_meaningful_text: bool,
}

impl<'a> XhtmlConverter<'a> {
    fn new(
        chapter_zip_path: &'a str,
        read_zip: &'a dyn Fn(&str) -> Result<Vec<u8>, String>,
        settings: TextViewSettings,
        sheets: &'a [Stylesheet],
    ) -> Self {
        Self {
            chapter_zip_path,
            read_zip,
            settings,
            sheets,
            stack: Vec::new(),
            lists: Vec::new(),
            blocks: Vec::new(),
            anchor_chars: Vec::new(),
            pending_inlines: Vec::new(),
            table: None,
            ignore_depth: 0,
            overflow_depth: 0,
            char_cursor: 0,
            saw_meaningful_text: false,
        }
    }

    fn process(&mut self, tokens: &[XmlToken]) {
        for tok in tokens {
            match tok {
                XmlToken::StartTag { name, attrs, self_closing } => self.on_start(name, attrs, *self_closing),
                XmlToken::EndTag { name } => self.on_end(name),
                XmlToken::Text(t) => self.on_text(t),
            }
        }
        self.flush_inlines();
    }

    fn finish(mut self) -> ParsedChapter {
        if !self.saw_meaningful_text && self.blocks.len() == 1 {
            if let Block::Image { is_cover_page, .. } = &mut self.blocks[0] {
                *is_cover_page = true;
            }
        }
        ParsedChapter { blocks: self.blocks, anchor_chars: self.anchor_chars }
    }

    fn is_hidden(&self) -> bool {
        self.ignore_depth > 0 || self.stack.iter().any(|f| f.display_none)
    }

    fn current_css(&self) -> ComputedCss {
        self.stack.last().map(|f| f.css).unwrap_or_default()
    }

    fn current_indent(&self) -> BlockIndent {
        let quote = self.stack.iter().filter(|f| f.quote).count() as u16;
        let dd_cnt = self.stack.iter().filter(|f| f.dd).count() as u16;
        BlockIndent { quote, list: self.lists.len() as u16 + dd_cnt }
    }

    fn current_inline_style(&self) -> TextRunStyle {
        let css = self.current_css();
        let body_pt = self.settings.font_size_pt;
        let serif_fam = self.settings.serif.then(dwrite_text::pick_serif_font);
        let mono = self.stack.iter().any(|f| f.mono);
        let href = self.stack.iter().rev().find_map(|f| f.href.as_ref());
        let sup_sub = self.stack.iter().rev().find(|f| f.sup_sub != 0).map_or(0, |f| f.sup_sub);
        let in_quote = self.stack.iter().any(|f| f.quote);
        let in_figcap = self.stack.iter().any(|f| f.figcaption);
        let in_dt = self.stack.iter().any(|f| f.dt);
        let heading_lvl = self.stack.iter().rev().find_map(|f| f.heading_level);

        let mut size_pt = if let Some(lvl) = heading_lvl {
            let idx = (lvl as usize).saturating_sub(1).min(HEADING_SIZES.len() - 1);
            HEADING_SIZES[idx] * (body_pt / DEFAULT_BODY_PT) * (css.font_scale / 1.0)
        } else {
            body_pt * css.font_scale
        };
        if mono {
            size_pt = (size_pt * (DEFAULT_MONO_PT / DEFAULT_BODY_PT)).max(7.5);
        }
        if in_figcap {
            size_pt = (size_pt * 0.9).max(8.0);
        }
        let mut y_offset_pt = 0.0;
        if sup_sub > 0 {
            size_pt = (size_pt * 0.72).max(6.5);
            y_offset_pt = -body_pt * 0.30;
        } else if sup_sub < 0 {
            size_pt = (size_pt * 0.72).max(6.5);
            y_offset_pt = body_pt * 0.18;
        }

        let color = if href.is_some() {
            COLOR_LINK
        } else if let Some(c) = css.color {
            c
        } else if mono {
            COLOR_CODE_TEXT
        } else if in_quote || in_figcap {
            COLOR_QUOTE
        } else {
            COLOR_BODY
        };

        TextRunStyle {
            font_family: if mono { "Consolas" } else { serif_fam.unwrap_or("Segoe UI") },
            size_pt: size_pt.clamp(6.5, 40.0),
            bold: css.bold.unwrap_or(heading_lvl.is_some() || in_dt),
            italic: css.italic.unwrap_or(in_figcap),
            underline: css.underline.unwrap_or(href.is_some()),
            strike: css.strike.unwrap_or(false),
            color,
            bg_color: if mono { Some(COLOR_CODE_PILL) } else { None },
            y_offset_pt,
        }
    }

    fn flush_inlines(&mut self) {
        while self.pending_inlines.last().is_some_and(|i| matches!(i, Inline::SoftBreak)) {
            self.pending_inlines.pop();
        }
        if self.pending_inlines.is_empty() {
            return;
        }
        let inlines = std::mem::take(&mut self.pending_inlines);
        let chars = count_inlines_chars(&inlines);
        let indent = self.current_indent();
        let css = self.current_css();
        let align = css.align.unwrap_or(TextHAlign::Left);
        let scale = self.settings.font_size_pt / DEFAULT_BODY_PT;
        let mb = css.margin_bottom_pt.unwrap_or(6.5 * scale);
        let mt = css.margin_top_pt.unwrap_or(0.0);

        if let Some(hl) = self.stack.iter().rev().find_map(|f| f.heading_level) {
            self.blocks.push(Block::Heading {
                level: hl,
                id_slug: String::new(),
                inlines,
                indent,
                align: css.align.unwrap_or(TextHAlign::Left),
                margin_top_pt: mt,
                margin_bottom_pt: css.margin_bottom_pt.unwrap_or(0.0),
                page_break_before: css.break_before,
                page_break_after: css.break_after,
                char_start: self.char_cursor,
            });
        } else if let Some(marker) = self.take_list_marker() {
            self.blocks.push(Block::ListItem {
                marker,
                inlines,
                indent,
                margin_top_pt: mt,
                margin_bottom_pt: mb.min(8.0),
                char_start: self.char_cursor,
            });
        } else {
            self.blocks.push(Block::RichParagraph {
                inlines,
                indent,
                align,
                first_line_indent_pt: css.text_indent_pt,
                margin_top_pt: mt,
                margin_bottom_pt: mb,
                page_break_before: css.break_before,
                page_break_after: css.break_after,
                char_start: self.char_cursor,
            });
        }
        self.char_cursor += chars.saturating_add(1);
    }

    fn take_list_marker(&mut self) -> Option<ListMarker> {
        let top = self.lists.last_mut()?;
        if !top.first_block {
            return Some(ListMarker::None);
        }
        top.first_block = false;
        if top.ordered {
            let n = top.next_num;
            top.next_num = top.next_num.saturating_add(1);
            Some(ListMarker::Number(n))
        } else {
            Some(ListMarker::Bullet)
        }
    }

    fn on_start(&mut self, raw_name: &str, attrs: &[(String, String)], self_closing: bool) {
        let local = local_tag_name(raw_name).to_ascii_lowercase();
        if matches!(local.as_str(), "head" | "title" | "script" | "style") {
            if !self_closing {
                self.ignore_depth += 1;
            }
            return;
        }
        if self.ignore_depth > 0 {
            if !self_closing {
                self.ignore_depth += 1;
            }
            return;
        }

        if self.overflow_depth > 0 {
            if !self_closing {
                self.overflow_depth += 1;
            }
            return;
        }
        if self.stack.len() >= crate::safe_alloc::MAX_RECURSION_DEPTH {
            if !self_closing {
                self.overflow_depth = 1;
            }
            return;
        }

        let id = attr_val(attrs, "id").or_else(|| attr_val(attrs, "name")).map(str::to_string);
        if let Some(ref anchor) = id {
            if !self.is_hidden() {
                self.anchor_chars.push((anchor.clone(), self.char_cursor));
            }
        }

        let classes: Vec<String> = attr_val(attrs, "class")
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let inline_css = attr_val(attrs, "style");

        // Build match slice without reallocating ancestors repeatedly:
        let mut match_chain: Vec<ElemMatch<'_>> = Vec::with_capacity(self.stack.len() + 1);
        for f in &self.stack {
            match_chain.push(ElemMatch {
                tag: &f.tag,
                id: f.id.as_deref(),
                classes: f.classes.iter().map(String::as_str).collect(),
            });
        }
        let class_refs: Vec<&str> = classes.iter().map(String::as_str).collect();
        match_chain.push(ElemMatch { tag: &local, id: id.as_deref(), classes: class_refs });

        let parent_css = self.current_css();
        let mut css = resolve_element_css(self.sheets, &match_chain, &parent_css, inline_css, self.settings.font_size_pt);
        apply_tag_default_css(&local, &mut css);

        let hidden_now = self.is_hidden() || css.display_none;
        if !hidden_now && is_block_boundary_tag(&local) && !self.stack.iter().any(|f| f.pre) {
            if self.table.as_ref().is_none_or(|t| !t.in_cell) {
                self.flush_inlines();
            }
        }

        if !hidden_now {
            match local.as_str() {
                "br" => {
                    if self.table.as_ref().is_some_and(|t| t.in_cell) {
                        if let Some(tb) = &mut self.table {
                            tb.cell_inlines.push(Inline::HardBreak);
                        }
                    } else if self.stack.iter().any(|f| f.pre) {
                        self.push_inline(Inline::HardBreak);
                    } else {
                        self.pending_inlines.push(Inline::HardBreak);
                    }
                    return;
                }
                "hr" => {
                    self.flush_inlines();
                    self.blocks.push(Block::Rule { indent: self.current_indent(), char_start: self.char_cursor });
                    self.char_cursor += 2;
                    return;
                }
                "img" | "image" => {
                    let src = attr_val(attrs, "src").or_else(|| attr_val(attrs, "href")).unwrap_or("");
                    let alt = attr_val(attrs, "alt").unwrap_or("");
                    self.push_zip_image(src, alt);
                    return;
                }
                _ => {}
            }
        }

        let heading_level = match local.as_str() {
            "h1" => Some(1),
            "h2" => Some(2),
            "h3" => Some(3),
            "h4" => Some(4),
            "h5" => Some(5),
            "h6" => Some(6),
            _ => None,
        };
        let frame = DomFrame {
            tag: local.clone(),
            id,
            classes,
            css,
            display_none: css.display_none,
            href: (local == "a").then(|| attr_val(attrs, "href").map(str::to_string)).flatten(),
            mono: matches!(local.as_str(), "code" | "kbd" | "tt" | "pre"),
            sup_sub: match local.as_str() {
                "sup" => 1,
                "sub" => -1,
                _ => 0,
            },
            pre: local == "pre",
            quote: local == "blockquote",
            dt: local == "dt",
            dd: local == "dd",
            figcaption: local == "figcaption",
            heading_level,
        };

        if !hidden_now {
            match local.as_str() {
                "ul" if self.lists.len() < crate::safe_alloc::MAX_RECURSION_DEPTH => {
                    self.lists.push(ListStackEntry { ordered: false, next_num: 1, first_block: false });
                }
                "ol" if self.lists.len() < crate::safe_alloc::MAX_RECURSION_DEPTH => {
                    let start = attr_val(attrs, "start").and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(1);
                    self.lists.push(ListStackEntry { ordered: true, next_num: start, first_block: false });
                }
                "li" => {
                    if let Some(top) = self.lists.last_mut() {
                        if let Some(v) = attr_val(attrs, "value").and_then(|s| s.trim().parse::<u64>().ok()) {
                            top.next_num = v;
                        }
                        top.first_block = true;
                    }
                }
                "table" => {
                    self.table = Some(TableBuild {
                        alignments: Vec::new(),
                        headers: Vec::new(),
                        rows: Vec::new(),
                        cur_row: Vec::new(),
                        cur_cell_is_head: false,
                        in_cell: false,
                        cell_inlines: Vec::new(),
                    });
                }
                "tr" => {
                    if let Some(tb) = &mut self.table {
                        tb.cur_row.clear();
                        tb.cur_cell_is_head = false;
                    }
                }
                "th" | "td" => {
                    if let Some(tb) = &mut self.table {
                        tb.in_cell = true;
                        tb.cur_cell_is_head |= local == "th";
                        tb.cell_inlines.clear();
                        if tb.alignments.len() <= tb.cur_row.len() {
                            tb.alignments.push(TableAlign::Left);
                        }
                        if let Some(al) = css.align {
                            let idx = tb.cur_row.len();
                            tb.alignments[idx] = match al {
                                TextHAlign::Center => TableAlign::Center,
                                TextHAlign::Right => TableAlign::Right,
                                _ => TableAlign::Left,
                            };
                        }
                    }
                }
                _ => {}
            }
        }

        if !self_closing {
            self.stack.push(frame);
        }
    }

    fn on_end(&mut self, raw_name: &str) {
        if self.overflow_depth > 0 {
            self.overflow_depth -= 1;
            return;
        }
        let local = local_tag_name(raw_name).to_ascii_lowercase();
        if self.ignore_depth > 0 {
            self.ignore_depth -= 1;
            return;
        }
        // Tolerantly unwind stack up to matching tag, flushing each block before popping its context.
        let Some(pos) = self.stack.iter().rposition(|f| f.tag == local) else {
            return;
        };
        while self.stack.len() > pos {
            let was_hidden = self.is_hidden();
            let top_tag = self.stack.last().map_or(String::new(), |f| f.tag.clone());
            if !was_hidden {
                if top_tag == "pre" {
                    let code = std::mem::take(&mut self.pending_inlines);
                    let text = crate::markdown::inlines_plain_text(&code);
                    if !text.is_empty() {
                        let chars = text.chars().count() as u32;
                        let _ = self.take_list_marker();
                        self.blocks.push(Block::CodeBlock {
                            text,
                            is_front_matter: false,
                            indent: self.current_indent(),
                            char_start: self.char_cursor,
                        });
                        self.char_cursor += chars.saturating_add(1);
                    }
                } else {
                    match top_tag.as_str() {
                        "td" | "th" => {
                            if let Some(tb) = &mut self.table {
                                let cell = std::mem::take(&mut tb.cell_inlines);
                                tb.cur_row.push(cell);
                                tb.in_cell = false;
                            }
                        }
                        "tr" => {
                            if let Some(tb) = &mut self.table {
                                let row = std::mem::take(&mut tb.cur_row);
                                if !row.is_empty() {
                                    if tb.cur_cell_is_head && tb.headers.is_empty() {
                                        tb.headers = row;
                                    } else {
                                        tb.rows.push(row);
                                    }
                                }
                            }
                        }
                        "table" => {
                            if let Some(mut tb) = self.table.take() {
                                let ncols = tb
                                    .alignments
                                    .len()
                                    .max(tb.headers.len())
                                    .max(tb.rows.iter().map(|r| r.len()).max().unwrap_or(0));
                                if ncols > 0 {
                                    tb.alignments.resize(ncols, TableAlign::Left);
                                    if tb.headers.is_empty() && !tb.rows.is_empty() {
                                        tb.headers = tb.rows.remove(0);
                                    }
                                    tb.headers.resize_with(ncols, Vec::new);
                                    for r in &mut tb.rows {
                                        r.resize_with(ncols, Vec::new);
                                    }
                                    self.blocks.push(Block::Table {
                                        alignments: tb.alignments,
                                        headers: tb.headers,
                                        rows: tb.rows,
                                        indent: self.current_indent(),
                                        char_start: self.char_cursor,
                                    });
                                    self.char_cursor += 8;
                                }
                            }
                        }
                        "ul" | "ol" => {
                            self.flush_inlines();
                            self.lists.pop();
                        }
                        _ if is_block_boundary_tag(&top_tag) => {
                            self.flush_inlines();
                        }
                        _ => {}
                    }
                }
            }
            self.stack.pop();
        }
    }

    fn on_text(&mut self, text: &str) {
        if self.is_hidden() {
            return;
        }
        let in_pre = self.stack.iter().any(|f| f.pre);
        if in_pre {
            let trimmed = text.trim_end_matches('\r');
            if !trimmed.is_empty() {
                self.saw_meaningful_text = true;
                self.push_inline(Inline::Text { text: trimmed.to_string(), style: self.current_inline_style() });
            }
            return;
        }
        let at_block_start = if self.table.as_ref().is_some_and(|t| t.in_cell) {
            self.table.as_ref().is_some_and(|t| t.cell_inlines.is_empty())
        } else {
            self.pending_inlines.is_empty()
        };
        let mut collapsed = collapse_html_ws(text);
        if at_block_start && collapsed.starts_with(' ') {
            collapsed = collapsed.trim_start_matches(' ').to_string();
        }
        if collapsed.is_empty() {
            return;
        }
        if collapsed.chars().all(|c| c == ' ') && at_block_start {
            return;
        }
        if !collapsed.trim().is_empty() {
            self.saw_meaningful_text = true;
        }
        let st = self.current_inline_style();
        let href = self.stack.iter().rev().find_map(|f| f.href.clone());
        let mono = self.stack.iter().any(|f| f.mono);
        // Chunk huge single text runs so 50 MB chapters never stall DirectWrite on one layout.
        const MAX_INLINE_CHUNK: usize = 16_384;
        if collapsed.len() > MAX_INLINE_CHUNK && self.table.is_none() {
            let mut off = 0usize;
            while off < collapsed.len() {
                let mut end = (off + MAX_INLINE_CHUNK).min(collapsed.len());
                while end < collapsed.len() && !collapsed.is_char_boundary(end) {
                    end -= 1;
                }
                if end < collapsed.len() {
                    if let Some(sp) = collapsed[off..end].rfind(' ') {
                        if sp > 0 {
                            end = off + sp + 1;
                        }
                    }
                }
                if end == off {
                    end = collapsed[off..].chars().next().map_or(collapsed.len(), |c| off + c.len_utf8());
                }
                let piece = collapsed[off..end].to_string();
                let inl = if let Some(ref url) = href {
                    Inline::Link { text: piece, url: url.clone(), style: st }
                } else if mono {
                    Inline::Code { text: piece, style: st }
                } else {
                    Inline::Text { text: piece, style: st }
                };
                self.push_inline(inl);
                self.flush_inlines();
                off = end;
            }
            return;
        }
        let inl = if let Some(url) = href {
            Inline::Link { text: collapsed, url, style: st }
        } else if mono {
            Inline::Code { text: collapsed, style: st }
        } else {
            Inline::Text { text: collapsed, style: st }
        };
        self.push_inline(inl);
    }

    fn push_inline(&mut self, inl: Inline) {
        if let Some(tb) = &mut self.table {
            if tb.in_cell {
                tb.cell_inlines.push(inl);
                return;
            }
        }
        self.pending_inlines.push(inl);
        if self.pending_inlines.len() >= 512 {
            self.flush_inlines();
        }
    }

    fn push_zip_image(&mut self, src: &str, alt: &str) {
        if self.table.as_ref().is_some_and(|t| t.in_cell) {
            if !alt.is_empty() {
                self.push_inline(Inline::Text { text: format!("[{alt}]"), style: self.current_inline_style() });
            }
            return;
        }
        self.flush_inlines();
        let indent = self.current_indent();
        let max_w = (CONTENT_WIDTH_PT - indent.left_pt()).max(120.0);
        let (zip_entry, w_pt, h_pt, error_note) = match resolve_zip_href(self.chapter_zip_path, src) {
            HrefTarget::Zip { entry, .. } => match (self.read_zip)(&entry) {
                Ok(bytes) => match image_doc::picture_dimensions_bytes(&bytes, Some(&entry)) {
                    Ok((pw, ph)) => {
                        let (mut w, mut h) = image_doc::size_to_points(pw, ph);
                        if w > max_w {
                            let s = max_w / w;
                            w *= s;
                            h *= s;
                        }
                        if h > CONTENT_HEIGHT_PT {
                            let s = CONTENT_HEIGHT_PT / h;
                            w *= s;
                            h *= s;
                        }
                        (Some(entry), w.max(12.0), h.max(12.0), None)
                    }
                    Err(_) => (None, max_w.min(400.0), 54.0, Some("Unsupported EPUB image".to_string())),
                },
                Err(_) => (None, max_w.min(400.0), 54.0, Some("Image missing in archive".to_string())),
            },
            HrefTarget::External(_) => (None, max_w.min(400.0), 54.0, Some("Remote image not loaded".to_string())),
            _ => (None, max_w.min(400.0), 54.0, Some("Blocked image path".to_string())),
        };
        let alt_chars = alt.chars().count().max(1) as u32;
        self.blocks.push(Block::Image {
            src: src.to_string(),
            alt: alt.to_string(),
            resolved_path: None,
            zip_entry,
            is_cover_page: false,
            width_pt: w_pt,
            height_pt: h_pt,
            error_note,
            indent,
            char_start: self.char_cursor,
        });
        self.char_cursor += alt_chars.saturating_add(1);
    }
}

fn apply_tag_default_css(local: &str, css: &mut ComputedCss) {
    match local {
        "b" | "strong" => css.bold = Some(true),
        "i" | "em" => css.italic = Some(true),
        "u" => css.underline = Some(true),
        "s" | "del" | "strike" => css.strike = Some(true),
        _ => {}
    }
}

fn is_block_boundary_tag(local: &str) -> bool {
    matches!(
        local,
        "p" | "div" | "section" | "article" | "aside" | "nav" | "header" | "footer"
            | "figure" | "figcaption" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "li" | "ul" | "ol" | "dl" | "dt" | "dd" | "pre" | "table" | "tr" | "hr"
    )
}

fn count_inlines_chars(inlines: &[Inline]) -> u32 {
    inlines
        .iter()
        .map(|i| match i {
            Inline::Text { text, .. } | Inline::Link { text, .. } | Inline::Code { text, .. } => text.chars().count() as u32,
            Inline::SoftBreak | Inline::HardBreak => 1,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_epub_zip_hrefs_and_blocks_unsafe_schemes() {
        assert_eq!(
            resolve_zip_href("OEBPS/Text/ch1.xhtml", "../Text/ch2.xhtml#sec-3"),
            HrefTarget::Zip { entry: "OEBPS/Text/ch2.xhtml".into(), fragment: Some("sec-3".into()) }
        );
        assert_eq!(
            resolve_zip_href("OEBPS/ch1.xhtml", "#fn-1"),
            HrefTarget::Fragment("fn-1".into())
        );
        assert_eq!(
            resolve_zip_href("ch1.xhtml", "https://example.com/a"),
            HrefTarget::External("https://example.com/a".into())
        );
        for bad in ["javascript:alert(1)", "file:///C:/a.txt", "C:\\foo.epub", ""] {
            assert_eq!(resolve_zip_href("OEBPS/ch1.xhtml", bad), HrefTarget::Blocked);
        }
    }

    #[test]
    fn tokenizes_entities_comments_cdata_mismatched_and_converts_blocks() {
        let html = "<?xml version=\"1.0\"?>\
            <html><head><title>Ignored</title><style>.hide { display: none; } p.c { text-align: center; }</style></head>\
            <body>\
            <!-- comment -->\
            <h1 id=\"top\">Title &mdash; &#x2019;Hi&#39;</h1>\
            <p class=\"c\">Word   with\n<b>bold</b>, <i>it</i>, <u>un</u>, <s>st</s>, <sup>1</sup>, &nbsp;and <![CDATA[a < b]]>.</p>\
            <div class=\"hide\">Secret hidden</div>\
            <ul><li>First<ol start=\"4\"><li>Four</li></ol></li></ul>\
            <table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>\
            <p>Unclosed <span>text<unknown-tag> kept</unknown-tag></p>\
            </body></html>";
        let parsed = xhtml_to_chapter_blocks(html, "OEBPS/ch1.xhtml", &|_| Err("none".into()), TextViewSettings::epub_default());
        assert!(parsed.anchor_chars.iter().any(|(id, _)| id == "top"));
        assert!(matches!(&parsed.blocks[0], Block::Heading { level: 1, .. }));
        assert!(matches!(&parsed.blocks[1], Block::RichParagraph { align: TextHAlign::Center, .. }));
        assert!(!parsed.blocks.iter().any(|b| format!("{b:?}").contains("Secret hidden")));
        assert!(parsed.blocks.iter().any(|b| matches!(b, Block::ListItem { marker: ListMarker::Number(4), .. })));
        assert!(parsed.blocks.iter().any(|b| matches!(b, Block::Table { .. })));
    }
}
