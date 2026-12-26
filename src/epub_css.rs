use crate::dwrite_text::TextHAlign;

/// Element identity passed up the DOM stack during CSS cascade matching.
#[derive(Clone, Debug)]
pub struct ElemMatch<'a> {
    pub tag: &'a str,
    pub id: Option<&'a str>,
    pub classes: Vec<&'a str>,
}

/// Subset of CSS properties honored on EPUB XHTML elements.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComputedCss {
    pub align: Option<TextHAlign>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub text_indent_pt: f32,
    pub margin_top_pt: Option<f32>,
    pub margin_bottom_pt: Option<f32>,
    pub font_scale: f32,
    pub display_none: bool,
    pub break_before: bool,
    pub break_after: bool,
    pub color: Option<u32>,
}

impl Default for ComputedCss {
    fn default() -> Self {
        Self {
            align: None,
            bold: None,
            italic: None,
            underline: None,
            strike: None,
            text_indent_pt: 0.0,
            margin_top_pt: None,
            margin_bottom_pt: None,
            font_scale: 1.0,
            display_none: false,
            break_before: false,
            break_after: false,
            color: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SimpleSel {
    pub tag: Option<String>,
    pub class: Option<String>,
    pub id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CssDecl {
    pub prop: String,
    pub val: String,
}

#[derive(Clone, Debug)]
pub struct CssRule {
    pub chain: Vec<SimpleSel>,
    pub spec: u32,
    pub order: u32,
    pub decls: Vec<CssDecl>,
}

#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<CssRule>,
}

impl Stylesheet {
    /// Parse a CSS stylesheet string into simple/descendant selector rules.
    pub fn parse(css: &str) -> Self {
        let cleaned = strip_css_comments(css);
        let mut rules = Vec::new();
        let mut order = 0u32;
        let mut i = 0usize;
        let bytes = cleaned.as_bytes();

        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'@' {
                i = skip_at_rule(&cleaned, i);
                continue;
            }
            let Some(open) = cleaned[i..].find('{').map(|p| i + p) else { break };
            let sel_raw = &cleaned[i..open];
            let Some(close) = find_matching_brace(&cleaned, open + 1) else { break };
            let body_raw = &cleaned[open + 1..close];
            let decls = parse_decls(body_raw);
            if !decls.is_empty() {
                for s in sel_raw.split(',') {
                    if let Some(chain) = parse_selector_chain(s) {
                        let spec = chain.iter().map(sel_specificity).sum();
                        rules.push(CssRule { chain, spec, order, decls: decls.clone() });
                        order += 1;
                    }
                }
            }
            i = close + 1;
        }
        Self { rules }
    }
}

/// Resolve cascaded CSS for `ancestors.last()`, applying inherited defaults and inline `style`.
pub fn resolve_element_css(
    sheets: &[Stylesheet],
    ancestors: &[ElemMatch<'_>],
    inherited: &ComputedCss,
    inline_style: Option<&str>,
    body_pt: f32,
) -> ComputedCss {
    let mut matched: Vec<&CssRule> = Vec::new();
    for sheet in sheets {
        for r in &sheet.rules {
            if chain_matches(&r.chain, ancestors) {
                matched.push(r);
            }
        }
    }
    matched.sort_by_key(|r| (r.spec, r.order));

    let mut out = ComputedCss {
        align: inherited.align,
        bold: inherited.bold,
        italic: inherited.italic,
        underline: inherited.underline,
        strike: inherited.strike,
        color: inherited.color,
        font_scale: inherited.font_scale,
        ..ComputedCss::default()
    };

    for r in matched {
        for d in &r.decls {
            apply_decl(&d.prop, &d.val, body_pt, inherited.font_scale, &mut out);
        }
    }
    if let Some(inl) = inline_style {
        for d in parse_decls(inl) {
            apply_decl(&d.prop, &d.val, body_pt, inherited.font_scale, &mut out);
        }
    }
    out.font_scale = out.font_scale.clamp(0.7, 2.0);
    out
}

fn strip_css_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("/*") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        if let Some(end) = after.find("*/") {
            rest = &after[end + 2..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn skip_at_rule(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b';' {
            return i + 1;
        }
        if bytes[i] == b'{' {
            if let Some(close) = find_matching_brace(s, i + 1) {
                return close + 1;
            }
            return bytes.len();
        }
        i += 1;
    }
    bytes.len()
}

fn find_matching_brace(s: &str, start: usize) -> Option<usize> {
    let mut depth = 1usize;
    for (idx, b) in s[start..].bytes().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_selector_chain(raw: &str) -> Option<Vec<SimpleSel>> {
    let s = raw.trim();
    if s.is_empty() || s.contains('>') || s.contains('+') || s.contains('~') || s.contains(':') || s.contains('[') || s.contains('*') {
        return None;
    }
    let mut chain = Vec::new();
    for part in s.split_whitespace() {
        chain.push(parse_simple_selector(part)?);
    }
    (!chain.is_empty()).then_some(chain)
}

fn parse_simple_selector(part: &str) -> Option<SimpleSel> {
    let mut tag = None;
    let mut class = None;
    let mut id = None;

    if let Some(hash) = part.find('#') {
        let t = &part[..hash];
        let rest = &part[hash + 1..];
        if !t.is_empty() {
            tag = Some(t.to_ascii_lowercase());
        }
        if let Some(dot) = rest.find('.') {
            id = Some(rest[..dot].to_string());
            class = Some(rest[dot + 1..].to_string());
        } else if !rest.is_empty() {
            id = Some(rest.to_string());
        } else {
            return None;
        }
    } else if let Some(dot) = part.find('.') {
        let t = &part[..dot];
        let c = &part[dot + 1..];
        if c.is_empty() || c.contains('.') {
            return None;
        }
        if !t.is_empty() {
            tag = Some(t.to_ascii_lowercase());
        }
        class = Some(c.to_string());
    } else {
        tag = Some(part.to_ascii_lowercase());
    }
    Some(SimpleSel { tag, class, id })
}

fn sel_specificity(s: &SimpleSel) -> u32 {
    let mut sp = 0u32;
    if s.id.is_some() { sp += 10_000; }
    if s.class.is_some() { sp += 100; }
    if s.tag.is_some() { sp += 1; }
    sp
}

fn simple_matches(sel: &SimpleSel, el: &ElemMatch<'_>) -> bool {
    if let Some(t) = &sel.tag {
        if el.tag != t {
            return false;
        }
    }
    if let Some(id) = &sel.id {
        if el.id != Some(id.as_str()) {
            return false;
        }
    }
    if let Some(cls) = &sel.class {
        if !el.classes.contains(&cls.as_str()) {
            return false;
        }
    }
    true
}

fn chain_matches(chain: &[SimpleSel], ancestors: &[ElemMatch<'_>]) -> bool {
    let Some(last_sel) = chain.last() else { return false };
    let Some(target) = ancestors.last() else { return false };
    if !simple_matches(last_sel, target) {
        return false;
    }
    let mut anc_idx = ancestors.len() - 1;
    for sel in chain[..chain.len() - 1].iter().rev() {
        let mut found = false;
        while anc_idx > 0 {
            anc_idx -= 1;
            if simple_matches(sel, &ancestors[anc_idx]) {
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    true
}

fn parse_decls(body: &str) -> Vec<CssDecl> {
    let mut out = Vec::new();
    for stmt in body.split(';') {
        let Some((k, v)) = stmt.split_once(':') else { continue };
        let prop = k.trim().to_ascii_lowercase();
        let val = v.trim().trim_end_matches("!important").trim().to_string();
        if !prop.is_empty() && !val.is_empty() {
            out.push(CssDecl { prop, val });
        }
    }
    out
}

fn apply_decl(prop: &str, val: &str, body_pt: f32, parent_scale: f32, out: &mut ComputedCss) {
    let lower = val.to_ascii_lowercase();
    match prop {
        "text-align" => {
            out.align = match lower.as_str() {
                "left" | "start" => Some(TextHAlign::Left),
                "center" => Some(TextHAlign::Center),
                "right" | "end" => Some(TextHAlign::Right),
                "justify" => Some(TextHAlign::Justify),
                _ => out.align,
            };
        }
        "font-weight" => {
            out.bold = match lower.as_str() {
                "bold" | "bolder" => Some(true),
                "normal" | "lighter" => Some(false),
                n => n.parse::<u32>().ok().map(|w| w >= 600),
            };
        }
        "font-style" => {
            out.italic = match lower.as_str() {
                "italic" | "oblique" => Some(true),
                "normal" => Some(false),
                _ => out.italic,
            };
        }
        "text-decoration" | "text-decoration-line" => {
            if lower.contains("underline") { out.underline = Some(true); }
            if lower.contains("line-through") { out.strike = Some(true); }
            if lower == "none" {
                out.underline = Some(false);
                out.strike = Some(false);
            }
        }
        "text-indent" => {
            if let Some(pt) = parse_css_len(&lower, body_pt * parent_scale) {
                out.text_indent_pt = pt.clamp(0.0, 48.0);
            }
        }
        "margin-top" => {
            if let Some(pt) = parse_css_len(&lower, body_pt * parent_scale) {
                out.margin_top_pt = Some(pt.clamp(0.0, 42.0));
            }
        }
        "margin-bottom" => {
            if let Some(pt) = parse_css_len(&lower, body_pt * parent_scale) {
                out.margin_bottom_pt = Some(pt.clamp(0.0, 42.0));
            }
        }
        "margin" => {
            let parts: Vec<&str> = lower.split_whitespace().collect();
            let cur_pt = body_pt * parent_scale;
            if let Some(mt) = parts.first().and_then(|p| parse_css_len(p, cur_pt)) {
                out.margin_top_pt = Some(mt.clamp(0.0, 42.0));
            }
            let mb_tok = parts.get(2).or_else(|| parts.first());
            if let Some(mb) = mb_tok.and_then(|p| parse_css_len(p, cur_pt)) {
                out.margin_bottom_pt = Some(mb.clamp(0.0, 42.0));
            }
        }
        "font-size" => {
            if let Some(sc) = parse_font_scale(&lower, body_pt, parent_scale) {
                out.font_scale = sc.clamp(0.7, 2.0);
            }
        }
        "display" if lower == "none" => out.display_none = true,
        "page-break-before" | "break-before" => {
            out.break_before = matches!(lower.as_str(), "always" | "page" | "left" | "right");
        }
        "page-break-after" | "break-after" => {
            out.break_after = matches!(lower.as_str(), "always" | "page" | "left" | "right");
        }
        "color" => {
            if let Some(col) = parse_high_contrast_color(&lower) {
                out.color = Some(col);
            }
        }
        _ => {}
    }
}

fn parse_css_len(val: &str, ref_pt: f32) -> Option<f32> {
    if val == "0" {
        return Some(0.0);
    }
    if let Some(n) = val.strip_suffix("em").or_else(|| val.strip_suffix("rem")) {
        return n.trim().parse::<f32>().ok().map(|v| v * ref_pt);
    }
    if let Some(n) = val.strip_suffix('%') {
        return n.trim().parse::<f32>().ok().map(|v| (v / 100.0) * ref_pt);
    }
    if let Some(n) = val.strip_suffix("pt") {
        return n.trim().parse::<f32>().ok();
    }
    if let Some(n) = val.strip_suffix("px") {
        return n.trim().parse::<f32>().ok().map(|v| v * 0.75);
    }
    None
}

fn parse_font_scale(val: &str, body_pt: f32, parent_scale: f32) -> Option<f32> {
    if let Some(n) = val.strip_suffix("em") {
        return n.trim().parse::<f32>().ok().map(|v| parent_scale * v);
    }
    if let Some(n) = val.strip_suffix("rem") {
        return n.trim().parse::<f32>().ok();
    }
    if let Some(n) = val.strip_suffix('%') {
        return n.trim().parse::<f32>().ok().map(|v| parent_scale * (v / 100.0));
    }
    if let Some(n) = val.strip_suffix("pt") {
        return n.trim().parse::<f32>().ok().map(|v| v / body_pt.max(1.0));
    }
    if let Some(n) = val.strip_suffix("px") {
        return n.trim().parse::<f32>().ok().map(|v| (v * 0.75) / body_pt.max(1.0));
    }
    match val {
        "small" | "x-small" => Some(0.85),
        "medium" => Some(1.0),
        "large" => Some(1.2),
        "x-large" => Some(1.45),
        "xx-large" => Some(1.8),
        _ => None,
    }
}

/// Parse hex/rgb/named CSS color, accepting only colors with enough contrast against white (`>= 3.0:1`).
pub fn parse_high_contrast_color(val: &str) -> Option<u32> {
    let rgb = parse_raw_rgb(val)?;
    if has_readable_contrast_on_white(rgb) {
        Some(rgb)
    } else {
        None
    }
}

fn has_readable_contrast_on_white(rgb: u32) -> bool {
    let to_lin = |c: u32| -> f32 {
        let s = (c & 0xFF) as f32 / 255.0;
        if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    let lum = 0.2126 * to_lin(rgb >> 16) + 0.7152 * to_lin(rgb >> 8) + 0.0722 * to_lin(rgb);
    (1.0 + 0.05) / (lum + 0.05) >= 3.0
}

fn parse_raw_rgb(val: &str) -> Option<u32> {
    let s = val.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        let b = hex.as_bytes();
        if b.len() == 3 {
            let h = |x: u8| -> Option<u32> {
                let d = char::from(x).to_digit(16)?;
                Some(d * 17)
            };
            return Some((h(b[0])? << 16) | (h(b[1])? << 8) | h(b[2])?);
        }
        if b.len() == 6 {
            return u32::from_str_radix(hex, 16).ok().map(|v| v & 0x00FF_FFFF);
        }
        return None;
    }
    if let Some(inner) = s.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')) {
        let mut nums = inner.split(',').filter_map(|p| p.trim().parse::<u8>().ok());
        let (r, g, b) = (nums.next()?, nums.next()?, nums.next()?);
        return Some(((r as u32) << 16) | ((g as u32) << 8) | (b as u32));
    }
    match s.as_str() {
        "black" => Some(0x0000_0000),
        "navy" | "darkblue" => Some(0x0000_0080),
        "blue" | "mediumblue" => Some(0x0000_00EE),
        "darkgreen" | "green" => Some(0x0000_6400),
        "darkred" | "maroon" => Some(0x008B_0000),
        "crimson" | "firebrick" | "red" => Some(0x00B2_2222),
        "purple" | "indigo" => Some(0x004B_0082),
        "teal" => Some(0x0000_6D6D),
        "brown" | "saddlebrown" => Some(0x008B_4513),
        "gray" | "grey" | "dimgray" | "dimgrey" => Some(0x0059_5959),
        "darkslategray" | "darkslategrey" => Some(0x002F_4F4F),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_css_selectors_specificity_and_honored_properties() {
        let css = "/* comment */\n\
                   p { text-align: justify; text-indent: 1.5em; font-size: 100%; }\n\
                   div.chapter p.lead { text-align: center; font-weight: bold; font-style: italic; color: #1a4b8c; }\n\
                   .note { font-size: 0.5em; color: #eeee11; margin-top: 2em; page-break-before: always; }\n\
                   span > em { color: red; }\n";
        let sheet = Stylesheet::parse(css);
        assert!(sheet.rules.iter().all(|r| r.chain.len() <= 2)); // combinator '>' skipped cleanly

        let mut anc = vec![ElemMatch { tag: "div", id: None, classes: vec!["chapter"] }];
        let p_lead = ElemMatch { tag: "p", id: None, classes: vec!["lead"] };
        anc.push(p_lead);
        let st = resolve_element_css(&[sheet.clone()], &anc, &ComputedCss::default(), None, 11.0);
        assert_eq!(st.align, Some(TextHAlign::Center));
        assert_eq!(st.bold, Some(true));
        assert_eq!(st.italic, Some(true));
        assert_eq!(st.color, Some(0x001A_4B8C));
        assert!((st.text_indent_pt - 16.5).abs() < 0.05);

        let note = vec![ElemMatch { tag: "p", id: None, classes: vec!["note"] }];
        let note_st = resolve_element_css(&[sheet], &note, &ComputedCss::default(), None, 11.0);
        assert_eq!(note_st.font_scale, 0.7); // clamped 0.7..2.0
        assert_eq!(note_st.color, None); // low-contrast yellow rejected
        assert!(note_st.break_before);
        assert!((note_st.margin_top_pt.unwrap_or(0.0) - 22.0).abs() < 0.05);
    }
}
