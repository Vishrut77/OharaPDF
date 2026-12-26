use std::path::Path;

use mobi::Mobi;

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

/// Open a MOBI e-book as a flowing `FlowDocument` by extracting its HTML/text content.
pub fn open_mobi(path: &Path, settings: TextViewSettings) -> Result<FlowDocument, String> {
    let book = Mobi::from_path(path)
        .map_err(|e| format!("Failed to open MOBI '{}': {e}", path.display()))?;
    let raw_html = book.content_as_string_lossy();
    let plain = html_to_plain_text(&raw_html);
    let content = if plain.trim().is_empty() {
        "(This MOBI file contains no readable text.)".to_string()
    } else {
        plain
    };
    FlowDocument::open_text_from_string(&content, settings)
}

/// Lightweight HTML-to-text converter preserving paragraph and line breaks.
fn html_to_plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut chars = html.chars().peekable();
    let mut in_script_or_style = false;
    let mut last_was_newline = true;

    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::new();
            for tc in chars.by_ref() {
                if tc == '>' {
                    break;
                }
                tag.push(tc);
            }
            let lower = tag.trim().to_ascii_lowercase();
            let name = lower
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("");
            let is_close = lower.starts_with('/');

            if name == "script" || name == "style" {
                in_script_or_style = !is_close;
                continue;
            }
            if in_script_or_style {
                continue;
            }
            match name {
                "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "li" | "tr" | "mbp:pagebreak" => {
                    if !out.is_empty() && !last_was_newline {
                        out.push('\n');
                        if !is_close && (name == "p" || name.starts_with('h')) {
                            out.push('\n');
                        }
                        last_was_newline = true;
                    }
                }
                "br" => {
                    out.push('\n');
                    last_was_newline = true;
                }
                _ => {}
            }
            continue;
        }
        if in_script_or_style {
            continue;
        }
        if ch == '&' {
            let mut ent = String::new();
            let mut closed = false;
            for ec in chars.by_ref() {
                if ec == ';' {
                    closed = true;
                    break;
                }
                if ent.len() > 10 || ec.is_whitespace() {
                    ent.push(ec);
                    break;
                }
                ent.push(ec);
            }
            if closed {
                match ent.as_str() {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" | "#39" => out.push('\''),
                    "nbsp" | "#160" => out.push(' '),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        if let Ok(code) = u32::from_str_radix(&s[2..], 16) {
                            if let Some(c) = char::from_u32(code) {
                                out.push(c);
                            }
                        }
                    }
                    s if s.starts_with('#') => {
                        if let Ok(code) = s[1..].parse::<u32>() {
                            if let Some(c) = char::from_u32(code) {
                                out.push(c);
                            }
                        }
                    }
                    _ => {}
                }
                last_was_newline = false;
                continue;
            }
            out.push('&');
            out.push_str(&ent);
            last_was_newline = false;
            continue;
        }
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            if !last_was_newline {
                out.push(' ');
            }
            continue;
        }
        out.push(ch);
        last_was_newline = false;
    }
    out
}
