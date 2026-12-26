use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::annot::{self, AnnotKind, Annotation};
use crate::document::TextBox;
use crate::ink;

/// Page geometry metadata from PDF user space needed to invert screen points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PagePdfMeta {
    pub crop_box: (f64, f64, f64, f64),
    pub rotate_deg: u16,
}

/// Convert a page point `(sx, sy)` (top-left origin after page's `/Rotate`) back to PDF user space.
pub fn page_pt_to_pdf_user(meta: PagePdfMeta, sx: f64, sy: f64) -> (f64, f64) {
    let (x0, y0, x1, y1) = meta.crop_box;
    match meta.rotate_deg % 360 {
        90 => (x0 + sy, y0 + sx),
        180 => (x1 - sx, y0 + sy),
        270 => (x1 - sy, y1 - sx),
        _ => (x0 + sx, y1 - sy),
    }
}

/// Convert a page-point box to PDF user-space QuadPoints in `[TL, TR, BL, BR]` order.
pub fn box_to_pdf_quad(meta: PagePdfMeta, b: TextBox) -> [(f64, f64); 4] {
    let (x, y, w, h) = (b.x as f64, b.y as f64, b.width as f64, b.height as f64);
    [
        page_pt_to_pdf_user(meta, x, y),
        page_pt_to_pdf_user(meta, x + w, y),
        page_pt_to_pdf_user(meta, x, y + h),
        page_pt_to_pdf_user(meta, x + w, y + h),
    ]
}

/// Format current UTC time as a PDF date string `D:YYYYMMDDHHmmSSZ`.
pub fn current_pdf_date() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format_pdf_date(secs)
}

/// Compute PDF user-space `/Rect` `(x0, y0, x1, y1)` for a `size_pt x size_pt` sticky note.
pub fn note_pdf_rect(meta: PagePdfMeta, note_pos: (f32, f32), size_pt: f32) -> (f64, f64, f64, f64) {
    let side = annot::clamp_note_size_pt(size_pt) as f64;
    let (nx, ny) = (note_pos.0 as f64, note_pos.1 as f64);
    let (ux0, uy0) = page_pt_to_pdf_user(meta, nx, ny);
    let (ux1, uy1) = page_pt_to_pdf_user(meta, nx + side, ny + side);
    (ux0.min(ux1), uy0.min(uy1), ux0.max(ux1), uy0.max(uy1))
}

pub fn textbox_pdf_rect(meta: PagePdfMeta, pos: (f32, f32), box_size: (f32, f32)) -> (f64, f64, f64, f64) {
    let w = box_size.0.max(annot::MIN_TEXTBOX_W_PT) as f64;
    let h = box_size.1.max(annot::MIN_TEXTBOX_H_PT) as f64;
    let (nx, ny) = (pos.0 as f64, pos.1 as f64);
    let (ux0, uy0) = page_pt_to_pdf_user(meta, nx, ny);
    let (ux1, uy1) = page_pt_to_pdf_user(meta, nx + w, ny + h);
    (ux0.min(ux1), uy0.min(uy1), ux0.max(ux1), uy0.max(uy1))
}

/// Encode string as PDF text string: PDFDocEncoding for plain ASCII, else UTF-16BE with FEFF BOM.
pub fn encode_pdf_text_string(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 6);
    out.push(b'(');
    if text.is_ascii() {
        for &b in text.as_bytes() {
            push_escaped_pdf_byte(&mut out, b, false);
        }
    } else {
        out.extend_from_slice(&[0xFE, 0xFF]);
        for unit in text.encode_utf16() {
            let be = unit.to_be_bytes();
            push_escaped_pdf_byte(&mut out, be[0], true);
            push_escaped_pdf_byte(&mut out, be[1], true);
        }
    }
    out.push(b')');
    out
}

fn push_escaped_pdf_byte(out: &mut Vec<u8>, b: u8, escape_lf: bool) {
    match b {
        b'(' | b')' | b'\\' => {
            out.push(b'\\');
            out.push(b);
        }
        b'\r' => out.extend_from_slice(b"\\r"),
        b'\n' if escape_lf => out.extend_from_slice(b"\\n"),
        _ => out.push(b),
    }
}

/// Build `(ap_stream, rect_val, contents_val, c_val, ap_val, m_val)` for a modified sticky note.
pub fn build_modified_note_parts(
    annot: &Annotation,
    meta: PagePdfMeta,
    ap_obj_id: u32,
    date_str: &str,
) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let rect = note_pdf_rect(meta, annot.note_pos, annot.note_size);
    let ap_stream = build_note_ap_stream(annot, meta, rect);
    let rect_val = format!("[{:.3} {:.3} {:.3} {:.3}]", rect.0, rect.1, rect.2, rect.3).into_bytes();
    let contents_val = encode_pdf_text_string(&annot.note_text);
    let (r, g, b) = annot.color.to_pdf_rgb();
    let c_val = format!("[{r:.4} {g:.4} {b:.4}]").into_bytes();
    let ap_val = format!("<< /N {ap_obj_id} 0 R >>").into_bytes();
    let m_val = format!("({date_str})").into_bytes();
    (ap_stream, rect_val, contents_val, c_val, ap_val, m_val)
}

/// Format Unix timestamp in seconds as `D:YYYYMMDDHHmmSSZ`.
pub fn format_pdf_date(secs_since_epoch: u64) -> String {
    let days = (secs_since_epoch / 86_400) as i64;
    let rem = secs_since_epoch % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (y, m, d) = civil_from_days(days);
    format!("D:{y:04}{m:02}{d:02}{hour:02}{min:02}{sec:02}Z")
}

fn civil_from_days(days_since_1970: i64) -> (i64, u32, u32) {
    let z = days_since_1970 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

/// Build `(ap_stream, c_val, ap_ref_val, m_val)` for updating a modified annotation's `/C`, `/AP`, `/M`.
pub fn build_modified_annot_parts(
    annot: &Annotation,
    meta: PagePdfMeta,
    orig_rect: Option<(f64, f64, f64, f64)>,
    ap_obj_id: u32,
    date_str: &str,
) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let ap_stream = if annot.kind == AnnotKind::Ink {
        let user_strokes = ink::page_strokes_to_pdf_user(&annot.strokes, &meta);
        let rect = orig_rect.unwrap_or_else(|| ink_user_rect(&user_strokes, annot.thickness));
        let ops = ink::build_ink_pdf_ops(&user_strokes, annot.thickness, annot.color, annot.is_highlighter);
        wrap_form_xobject(&ops, rect, ink_ap_resources(annot.is_highlighter))
    } else {
        let quads: Vec<[(f64, f64); 4]> =
            annot.quads.iter().map(|&b| box_to_pdf_quad(meta, b)).collect();
        let rect = orig_rect.unwrap_or_else(|| bounding_rect(&quads));
        build_appearance_stream(annot, &quads, rect)
    };
    let (r, g, b) = annot.color.to_pdf_rgb();
    let c_val = format!("[{r:.4} {g:.4} {b:.4}]").into_bytes();
    let ap_val = format!("<< /N {ap_obj_id} 0 R >>").into_bytes();
    let m_val = format!("({date_str})").into_bytes();
    (ap_stream, c_val, ap_val, m_val)
}

/// Build the Form XObject appearance stream and annotation dictionary bytes for `annot`.
pub fn build_annot_objects(
    annot: &Annotation,
    meta: PagePdfMeta,
    page_ref: (u32, u16),
    ap_obj_id: u32,
    date_str: &str,
) -> (Vec<u8>, Vec<u8>) {
    if annot.kind == AnnotKind::Note {
        let rect = note_pdf_rect(meta, annot.note_pos, annot.note_size);
        let ap_stream = build_note_ap_stream(annot, meta, rect);
        let annot_dict = build_note_dict(annot, rect, page_ref, ap_obj_id, date_str);
        return (ap_stream, annot_dict);
    }
    if annot.kind == AnnotKind::TextBox {
        let rect = textbox_pdf_rect(meta, annot.note_pos, annot.box_size);
        let ap_stream = build_freetext_ap_stream(annot, rect);
        let annot_dict = build_freetext_dict(annot, rect, page_ref, ap_obj_id, date_str);
        return (ap_stream, annot_dict);
    }
    if annot.kind == AnnotKind::Ink {
        let user_strokes = ink::page_strokes_to_pdf_user(&annot.strokes, &meta);
        let rect = ink_user_rect(&user_strokes, annot.thickness);
        let ops = ink::build_ink_pdf_ops(&user_strokes, annot.thickness, annot.color, annot.is_highlighter);
        let ap_stream = wrap_form_xobject(&ops, rect, ink_ap_resources(annot.is_highlighter));
        let annot_dict = build_ink_dict(annot, &user_strokes, rect, page_ref, ap_obj_id, date_str);
        return (ap_stream, annot_dict);
    }
    let quads: Vec<[(f64, f64); 4]> =
        annot.quads.iter().map(|&b| box_to_pdf_quad(meta, b)).collect();
    let rect = bounding_rect(&quads);
    let ap_stream = build_appearance_stream(annot, &quads, rect);
    let annot_dict = build_annot_dict(annot, &quads, rect, page_ref, ap_obj_id, date_str);
    (ap_stream, annot_dict)
}

fn ink_user_rect(user_strokes: &[Vec<(f32, f32)>], thickness: f32) -> (f64, f64, f64, f64) {
    let (mut min_x, mut min_y) = (f64::MAX, f64::MAX);
    let (mut max_x, mut max_y) = (f64::MIN, f64::MIN);
    for s in user_strokes {
        for &(x, y) in s {
            min_x = min_x.min(x as f64);
            min_y = min_y.min(y as f64);
            max_x = max_x.max(x as f64);
            max_y = max_y.max(y as f64);
        }
    }
    let pad = (thickness as f64 * 0.5).max(0.5);
    (min_x - pad, min_y - pad, max_x + pad, max_y + pad)
}

fn ink_ap_resources(is_highlighter: bool) -> &'static str {
    if is_highlighter {
        " /Resources << /ExtGState << /GS0 << /Type /ExtGState /CA 0.400 /ca 0.400 /BM /Multiply >> >> >>"
    } else {
        ""
    }
}

fn build_ink_dict(
    annot: &Annotation,
    user_strokes: &[Vec<(f32, f32)>],
    rect: (f64, f64, f64, f64),
    page_ref: (u32, u16),
    ap_obj_id: u32,
    date_str: &str,
) -> Vec<u8> {
    let (r, g, b) = annot.color.to_pdf_rgb();
    let ink_list = ink::format_ink_list(user_strokes);
    let w = annot.thickness.max(0.1);
    let ca_entry = if annot.is_highlighter { " /CA 0.4" } else { "" };
    format!(
        "<< /Type /Annot /Subtype /Ink /P {} {} R /Rect [{:.3} {:.3} {:.3} {:.3}] /InkList {ink_list} /BS << /W {w:.2} >> /C [{r:.4} {g:.4} {b:.4}]{ca_entry} /F 4 /M ({date_str}) /AP << /N {ap_obj_id} 0 R >> >>",
        page_ref.0, page_ref.1, rect.0, rect.1, rect.2, rect.3
    )
    .into_bytes()
}

fn bounding_rect(quads: &[[(f64, f64); 4]]) -> (f64, f64, f64, f64) {
    let (mut min_x, mut min_y) = (f64::MAX, f64::MAX);
    let (mut max_x, mut max_y) = (f64::MIN, f64::MIN);
    for q in quads {
        for &(x, y) in q {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    (min_x, min_y, max_x.max(min_x + 0.5), max_y.max(min_y + 0.5))
}

fn build_annot_dict(
    annot: &Annotation,
    quads: &[[(f64, f64); 4]],
    rect: (f64, f64, f64, f64),
    page_ref: (u32, u16),
    ap_obj_id: u32,
    date_str: &str,
) -> Vec<u8> {
    let subtype = match annot.kind {
        AnnotKind::Highlight => "Highlight",
        AnnotKind::Underline => "Underline",
        AnnotKind::StrikeOut => "StrikeOut",
        AnnotKind::Squiggly => "Squiggly",
        AnnotKind::Ink => "Ink",
        AnnotKind::Note => "Text",
        AnnotKind::TextBox => "FreeText",
    };
    let (r, g, b) = rgb_norm(annot);
    let mut s = String::with_capacity(256);
    let _ = write!(
        s,
        "<< /Type /Annot /Subtype /{subtype} /P {} {} R /Rect [{:.3} {:.3} {:.3} {:.3}] /QuadPoints [",
        page_ref.0, page_ref.1, rect.0, rect.1, rect.2, rect.3
    );
    for (i, q) in quads.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        let _ = write!(
            s,
            "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3}",
            q[0].0, q[0].1, q[1].0, q[1].1, q[2].0, q[2].1, q[3].0, q[3].1
        );
    }
    let _ = write!(
        s,
        "] /C [{r:.4} {g:.4} {b:.4}] /F 4 /M ({date_str}) /AP << /N {ap_obj_id} 0 R >> >>"
    );
    s.into_bytes()
}

fn build_appearance_stream(
    annot: &Annotation,
    quads: &[[(f64, f64); 4]],
    rect: (f64, f64, f64, f64),
) -> Vec<u8> {
    let (r, g, b) = rgb_norm(annot);
    let mut ops = String::with_capacity(256);
    match annot.kind {
        AnnotKind::Highlight => {
            let _ = writeln!(ops, "q /GS0 gs {r:.4} {g:.4} {b:.4} rg");
            for q in quads {
                let _ = writeln!(
                    ops,
                    "{:.3} {:.3} m {:.3} {:.3} l {:.3} {:.3} l {:.3} {:.3} l h f",
                    q[2].0, q[2].1, q[3].0, q[3].1, q[1].0, q[1].1, q[0].0, q[0].1
                );
            }
            ops.push('Q');
        }
        AnnotKind::Underline | AnnotKind::StrikeOut => {
            let t = if annot.kind == AnnotKind::Underline { 0.08 } else { 0.5 };
            let w = annot.thickness.max(0.5);
            let _ = writeln!(ops, "q {r:.4} {g:.4} {b:.4} RG {w:.2} w");
            for q in quads {
                let p0 = lerp_pt(q[2], q[0], t);
                let p1 = lerp_pt(q[3], q[1], t);
                let _ = writeln!(ops, "{:.3} {:.3} m {:.3} {:.3} l S", p0.0, p0.1, p1.0, p1.1);
            }
            ops.push('Q');
        }
        AnnotKind::Squiggly => {
            let w = annot.thickness.max(0.5);
            let _ = writeln!(ops, "q {r:.4} {g:.4} {b:.4} RG {w:.2} w");
            for q in quads {
                append_squiggle_ops(&mut ops, q);
            }
            ops.push('Q');
        }
        AnnotKind::Ink | AnnotKind::Note | AnnotKind::TextBox => {}
    }

    let res = if annot.kind == AnnotKind::Highlight {
        " /Resources << /ExtGState << /GS0 << /Type /ExtGState /BM /Multiply >> >> >>"
    } else {
        ""
    };
    wrap_form_xobject(ops.as_bytes(), rect, res)
}

fn build_note_dict(
    annot: &Annotation,
    rect: (f64, f64, f64, f64),
    page_ref: (u32, u16),
    ap_obj_id: u32,
    date_str: &str,
) -> Vec<u8> {
    let (r, g, b) = rgb_norm(annot);
    let head = format!(
        "<< /Type /Annot /Subtype /Text /P {} {} R /Rect [{:.3} {:.3} {:.3} {:.3}] /Contents ",
        page_ref.0, page_ref.1, rect.0, rect.1, rect.2, rect.3
    );
    let mut out = head.into_bytes();
    out.extend_from_slice(&encode_pdf_text_string(&annot.note_text));
    let tail = format!(
        " /Name /Comment /C [{r:.4} {g:.4} {b:.4}] /F 28 /M ({date_str}) /Open false /AP << /N {ap_obj_id} 0 R >> >>"
    );
    out.extend_from_slice(tail.as_bytes());
    out
}

fn build_note_ap_stream(annot: &Annotation, meta: PagePdfMeta, rect: (f64, f64, f64, f64)) -> Vec<u8> {
    let (r, g, b) = rgb_norm(annot);
    let (nx, ny) = (annot.note_pos.0 as f64, annot.note_pos.1 as f64);
    let side = annot::clamp_note_size_pt(annot.note_size) as f64;
    let pt = |u: f64, v: f64| page_pt_to_pdf_user(meta, nx + u * side, ny + v * side);
    let edge_w = (side / 20.0 * 0.85).clamp(0.6, 1.6);
    let line_w = (side / 20.0 * 1.1).clamp(0.8, 2.2);
    let p0 = pt(0.08, 0.08);
    let p1 = pt(0.68, 0.08);
    let p2 = pt(0.92, 0.32);
    let p3 = pt(0.92, 0.92);
    let p4 = pt(0.08, 0.92);
    let pf = pt(0.68, 0.32);
    let l1a = pt(0.24, 0.50);
    let l1b = pt(0.76, 0.50);
    let l2a = pt(0.24, 0.68);
    let l2b = pt(0.64, 0.68);
    let ops = format!(
        "q {r:.4} {g:.4} {b:.4} rg 0.18 0.18 0.18 RG {edge_w:.2} w 1 j\n\
         {:.3} {:.3} m {:.3} {:.3} l {:.3} {:.3} l {:.3} {:.3} l {:.3} {:.3} l h B\n\
         {:.4} {:.4} {:.4} rg {:.3} {:.3} m {:.3} {:.3} l {:.3} {:.3} l h B\n\
         0.20 0.20 0.20 RG {line_w:.2} w 1 J {:.3} {:.3} m {:.3} {:.3} l S\n\
         {:.3} {:.3} m {:.3} {:.3} l S\nQ",
        p0.0, p0.1, p1.0, p1.1, p2.0, p2.1, p3.0, p3.1, p4.0, p4.1,
        r * 0.78, g * 0.78, b * 0.78, p1.0, p1.1, pf.0, pf.1, p2.0, p2.1,
        l1a.0, l1a.1, l1b.0, l1b.1,
        l2a.0, l2a.1, l2b.0, l2b.1
    );
    wrap_form_xobject(ops.as_bytes(), rect, "")
}

fn build_freetext_dict(
    annot: &Annotation,
    rect: (f64, f64, f64, f64),
    page_ref: (u32, u16),
    ap_obj_id: u32,
    date_str: &str,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(320);
    let c_entry = if annot.no_border {
        "[]".to_string()
    } else if annot.no_fill {
        "[0.3922 0.3922 0.3922]".to_string()
    } else {
        let (r, g, b) = annot.color.to_pdf_rgb();
        format!("[{:.4} {:.4} {:.4}]", r * 0.5, g * 0.5, b * 0.5)
    };
    let ic_entry = if annot.no_fill {
        "[]".to_string()
    } else {
        let (r, g, b) = annot.color.to_pdf_rgb();
        format!("[{r:.4} {g:.4} {b:.4}]")
    };
    let da = crate::annot_read::format_da_string(annot.font_size, annot.text_color);
    let head = format!(
        "<< /Type /Annot /Subtype /FreeText /P {} {} R /Rect [{:.3} {:.3} {:.3} {:.3}] /Q 0 /C {c_entry} /IC {ic_entry} /F 4 /DA ",
        page_ref.0, page_ref.1, rect.0, rect.1, rect.2, rect.3
    );
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(&encode_pdf_text_string(&da));
    out.extend_from_slice(b" /Contents ");
    out.extend_from_slice(&encode_pdf_text_string(&annot.note_text));
    let m = if annot.note_date.is_empty() { date_str } else { annot.note_date.as_str() };
    let tail = format!(" /M ({m}) /AP << /N {ap_obj_id} 0 R >> >>");
    out.extend_from_slice(tail.as_bytes());
    out
}

fn wrap_ascii_helv(text: &str, max_w: f64, font_pt: f64) -> Vec<String> {
    let avg_ch = (font_pt * 0.52).max(1.0);
    let max_chars = ((max_w / avg_ch).floor() as usize).max(1);
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            if cur.is_empty() {
                cur.push_str(word);
            } else if cur.len() + 1 + word.len() <= max_chars {
                cur.push(' ');
                cur.push_str(word);
            } else {
                lines.push(std::mem::take(&mut cur));
                cur.push_str(word);
            }
        }
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn build_freetext_ap_stream(annot: &Annotation, rect: (f64, f64, f64, f64)) -> Vec<u8> {
    let w = (rect.2 - rect.0).max(1.0);
    let h = (rect.3 - rect.1).max(1.0);
    let mut ops = Vec::with_capacity(512);
    if !annot.no_fill {
        let (r, g, b) = annot.color.to_pdf_rgb();
        let fill_op = format!("q {r:.4} {g:.4} {b:.4} rg {:.3} {:.3} {w:.3} {h:.3} re f Q\n", rect.0, rect.1);
        ops.extend_from_slice(fill_op.as_bytes());
    }
    if !annot.no_border {
        let (br, bg, bb) = if annot.no_fill {
            (0.3922, 0.3922, 0.3922)
        } else {
            let (r, g, b) = annot.color.to_pdf_rgb();
            (r * 0.5, g * 0.5, b * 0.5)
        };
        let b_op = format!("q {br:.4} {bg:.4} {bb:.4} RG 1 w {:.3} {:.3} {w:.3} {h:.3} re S Q\n", rect.0, rect.1);
        ops.extend_from_slice(b_op.as_bytes());
    }
    if annot.note_text.is_ascii() {
        let pad = annot::TEXTBOX_PADDING_PT as f64;
        let fsz = annot.font_size.clamp(6.0, 72.0) as f64;
        let line_h = fsz * 1.25;
        let (tr, tg, tb) = annot.text_color.to_pdf_rgb();
        let lines = wrap_ascii_helv(&annot.note_text, (w - pad * 2.0).max(8.0), fsz);
        let top_y = rect.3 - pad - fsz * 0.85;
        let mut t_ops = format!("BT /Helv {fsz:.1} Tf {tr:.4} {tg:.4} {tb:.4} rg\n");
        for (i, line) in lines.iter().enumerate() {
            let y = top_y - (i as f64) * line_h;
            if y < rect.1 + pad * 0.5 {
                break;
            }
            let _ = writeln!(t_ops, "1 0 0 1 {:.3} {y:.3} Tm", rect.0 + pad);
            ops.extend_from_slice(t_ops.as_bytes());
            t_ops.clear();
            ops.extend_from_slice(&encode_pdf_text_string(line));
            ops.extend_from_slice(b" Tj\n");
        }
        ops.extend_from_slice(b"ET\n");
        let res = " /Resources << /Font << /Helv << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >>";
        return wrap_form_xobject(&ops, rect, res);
    }

    // Non-ASCII (Hindi, Gujarati, emoji): render at 2x with DirectWrite as a Flate RGB inline image.
    let pad = annot::TEXTBOX_PADDING_PT;
    let bw_pt = annot.box_size.0.max(annot::MIN_TEXTBOX_W_PT);
    let bh_pt = annot.box_size.1.max(annot::MIN_TEXTBOX_H_PT);
    let mut style = crate::dwrite_text::TextRunStyle::body(annot.font_size.clamp(6.0, 72.0));
    style.font_family = "Segoe UI";
    style.color = annot.text_color.to_rgb_u32();
    let mut blk = crate::dwrite_text::DrawBlock::plain(
        pad,
        pad,
        (bw_pt - pad * 2.0).max(4.0),
        true,
        1.25,
        vec![crate::dwrite_text::StyledTextRun { text: &annot.note_text, style }],
    );
    let bg = if annot.no_fill { 0x00FF_FFFF } else { annot.color.to_rgb_u32() };
    blk.bg_rect = Some((0.0, 0.0, bw_pt, bh_pt, bg));
    let iw = ((bw_pt * 2.0).round() as u32).clamp(1, 2048);
    let ih = ((bh_pt * 2.0).round() as u32).clamp(1, 2048);
    if let Ok(bmp) = crate::dwrite_text::render_blocks_region(&[blk], 2.0, 0, 0, iw, ih) {
        let mut rgb = Vec::with_capacity((bmp.width * bmp.height * 3) as usize);
        for px in bmp.pixels.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&rgb, 6);
        let head = format!(
            "q {w:.3} 0 0 {h:.3} {:.3} {:.3} cm\nBI /W {} /H {} /CS /RGB /BPC 8 /F /Fl ID ",
            rect.0, rect.1, bmp.width, bmp.height
        );
        ops.extend_from_slice(head.as_bytes());
        ops.extend_from_slice(&compressed);
        ops.extend_from_slice(b"\nEI Q\n");
    }
    wrap_form_xobject(&ops, rect, "")
}

fn wrap_form_xobject(content: &[u8], rect: (f64, f64, f64, f64), res: &str) -> Vec<u8> {
    let mut stream = Vec::with_capacity(content.len() + 256);
    let head = format!(
        "<< /Type /XObject /Subtype /Form /FormType 1 /BBox [{:.3} {:.3} {:.3} {:.3}] /Matrix [1 0 0 1 0 0]{res} /Length {} >>\nstream\n",
        rect.0, rect.1, rect.2, rect.3, content.len()
    );
    stream.extend_from_slice(head.as_bytes());
    stream.extend_from_slice(content);
    stream.extend_from_slice(b"\nendstream");
    stream
}

fn append_squiggle_ops(ops: &mut String, q: &[(f64, f64); 4]) {
    let base0 = lerp_pt(q[2], q[0], 0.06);
    let base1 = lerp_pt(q[3], q[1], 0.06);
    let dx = base1.0 - base0.0;
    let dy = base1.1 - base0.1;
    let span = dx.hypot(dy);
    if span < 1.0 {
        return;
    }
    let ux = dx / span;
    let uy = dy / span;
    let up_x = q[0].0 - q[2].0;
    let up_y = q[0].1 - q[2].1;
    let qh = up_x.hypot(up_y).max(1.0);
    let amp = (qh * 0.14).clamp(1.0, 2.0);
    let pts = annot::squiggle_vertices(span.round() as i32, 1, 3);
    if let Some(&first) = pts.first() {
        let off = first.1.max(0) as f64 * amp;
        let p = (base0.0 + ux * first.0 as f64 + (up_x / qh) * off, base0.1 + uy * first.0 as f64 + (up_y / qh) * off);
        let _ = write!(ops, "{:.3} {:.3} m", p.0, p.1);
        for &pt in &pts[1..] {
            let v = if pt.1 > 0 { amp } else { 0.0 };
            let px = base0.0 + ux * pt.0 as f64 + (up_x / qh) * v;
            let py = base0.1 + uy * pt.0 as f64 + (up_y / qh) * v;
            let _ = write!(ops, " {:.3} {:.3} l", px, py);
        }
        ops.push_str(" S\n");
    }
}

fn lerp_pt(a: (f64, f64), b: (f64, f64), t: f64) -> (f64, f64) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

fn rgb_norm(annot: &Annotation) -> (f64, f64, f64) {
    (annot.color.r as f64 / 255.0, annot.color.g as f64 / 255.0, annot.color.b as f64 / 255.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annot::{AnnotState, Color};

    fn forward_like_hayro(meta: PagePdfMeta, ux: f64, uy: f64) -> (f64, f64) {
        let (x0, y0, x1, y1) = meta.crop_box;
        let (bw, bh) = (x1 - x0, y1 - y0);
        let ix = ux - x0;
        let iy = bh - (uy - y0);
        match meta.rotate_deg % 360 {
            90 => (bh - iy, ix),
            180 => (bw - ix, bh - iy),
            270 => (iy, bw - ix),
            _ => (ix, iy),
        }
    }

    #[test]
    fn converts_coordinates_for_all_rotations_and_offset_mediabox() {
        let crop_box = (100.0, 200.0, 700.0, 1000.0);
        for rot in [0u16, 90, 180, 270] {
            let meta = PagePdfMeta { crop_box, rotate_deg: rot };
            for (sx, sy) in [(0.0, 0.0), (123.5, 456.25), (300.0, 500.0)] {
                let (ux, uy) = page_pt_to_pdf_user(meta, sx, sy);
                let (rx, ry) = forward_like_hayro(meta, ux, uy);
                assert!((rx - sx).abs() < 1e-6, "rot={rot} sx={sx} rx={rx}");
                assert!((ry - sy).abs() < 1e-6, "rot={rot} sy={sy} ry={ry}");
            }
        }
    }

    #[test]
    fn quad_points_order_is_tl_tr_bl_br_and_rect_bounds_all_quads() {
        let meta = PagePdfMeta { crop_box: (50.0, 100.0, 650.0, 900.0), rotate_deg: 0 };
        let b = TextBox { x: 20.0, y: 30.0, width: 100.0, height: 15.0 };
        let q = box_to_pdf_quad(meta, b);
        // Expected user space: x in [70, 170], top y = 900 - 30 = 870, bottom y = 900 - 45 = 855.
        assert_eq!(q[0], (70.0, 870.0));  // TL
        assert_eq!(q[1], (170.0, 870.0)); // TR
        assert_eq!(q[2], (70.0, 855.0));  // BL
        assert_eq!(q[3], (170.0, 855.0)); // BR
        assert_eq!(bounding_rect(&[q]), (70.0, 855.0, 170.0, 870.0));
    }

    #[test]
    fn builds_valid_ap_and_annot_objects_for_all_four_kinds() {
        let meta = PagePdfMeta { crop_box: (0.0, 0.0, 600.0, 800.0), rotate_deg: 0 };
        for kind in [AnnotKind::Highlight, AnnotKind::Underline, AnnotKind::StrikeOut, AnnotKind::Squiggly] {
            let annot = Annotation {
                id: 1,
                pdf_ref: None,
                state: AnnotState::New,
                page: 0,
                kind,
                quads: vec![TextBox { x: 10.0, y: 20.0, width: 80.0, height: 12.0 }],
                strokes: Vec::new(),
                thickness: 1.0,
                color: Color::rgb(255, 235, 59),
                is_highlighter: false,
                note_pos: (0.0, 0.0),
                note_size: annot::DEFAULT_NOTE_SIZE_PT,
                note_text: String::new(),
                note_date: String::new(),
                box_size: annot::DEFAULT_TEXTBOX_SIZE_PT,
                text_color: annot::DEFAULT_TEXTBOX_TEXT,
                no_fill: false,
                no_border: false,
                font_size: annot::DEFAULT_TEXTBOX_FONT_PT,
            };
            let (ap, dict) = build_annot_objects(&annot, meta, (3, 0), 42, "D:20261205120000Z");
            let ap_str = std::str::from_utf8(&ap).unwrap();
            let dict_str = std::str::from_utf8(&dict).unwrap();
            assert!(ap_str.contains("/BBox [10.000 768.000 90.000 780.000]"));
            if kind == AnnotKind::Highlight {
                assert!(ap_str.contains("/BM /Multiply"));
            }
            assert!(dict_str.contains("/Type /Annot"));
            assert!(dict_str.contains("/AP << /N 42 0 R >>"));
            assert!(dict_str.contains("/F 4"));
        }
    }

    #[test]
    fn builds_ink_dict_and_ap_stream() {
        let meta = PagePdfMeta { crop_box: (0.0, 0.0, 600.0, 800.0), rotate_deg: 0 };
        let annot = Annotation {
            id: 2,
            pdf_ref: None,
            state: AnnotState::New,
            page: 0,
            kind: AnnotKind::Ink,
            quads: Vec::new(),
            strokes: vec![vec![(50.0, 100.0), (80.0, 120.0), (110.0, 100.0)]],
            thickness: 4.0,
            color: Color::rgb(0, 128, 255),
            is_highlighter: false,
            note_pos: (0.0, 0.0),
            note_size: annot::DEFAULT_NOTE_SIZE_PT,
            note_text: String::new(),
            note_date: String::new(),
            box_size: annot::DEFAULT_TEXTBOX_SIZE_PT,
            text_color: annot::DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: annot::DEFAULT_TEXTBOX_FONT_PT,
        };
        let (ap, dict) = build_annot_objects(&annot, meta, (3, 0), 99, "D:20261205120000Z");
        let ap_str = std::str::from_utf8(&ap).unwrap();
        let dict_str = std::str::from_utf8(&dict).unwrap();
        assert!(dict_str.contains("/Subtype /Ink"));
        assert!(dict_str.contains("/InkList [[50.00 700.00 80.00 680.00 110.00 700.00]]"));
        assert!(dict_str.contains("/BS << /W 4.00 >>"));
        assert!(ap_str.contains("1 J 1 j 4.00 w"));
        assert!(ap_str.contains("/BBox [48.000 678.000 112.000 702.000]"));

        let hl_ink = Annotation { is_highlighter: true, ..annot };
        let (hap, hdict) = build_annot_objects(&hl_ink, meta, (3, 0), 100, "D:20261205120000Z");
        let hap_str = std::str::from_utf8(&hap).unwrap();
        let hdict_str = std::str::from_utf8(&hdict).unwrap();
        assert!(hdict_str.contains("/CA 0.4"));
        assert!(hap_str.contains("/BM /Multiply"));
        assert!(hap_str.contains("0 J 1 j"));
    }

    #[test]
    fn formats_unix_timestamp_to_pdf_date() {
        assert_eq!(format_pdf_date(0), "D:19700101000000Z");
        assert_eq!(format_pdf_date(1_764_936_000), "D:20251205120000Z");
    }

    #[test]
    fn builds_text_note_dict_ap_and_encodes_contents() {
        let meta = PagePdfMeta { crop_box: (40.0, 20.0, 640.0, 820.0), rotate_deg: 0 };
        let note = Annotation {
            id: 3,
            pdf_ref: None,
            state: AnnotState::New,
            page: 0,
            kind: AnnotKind::Note,
            quads: Vec::new(),
            strokes: Vec::new(),
            thickness: 1.0,
            color: Color::rgb(255, 235, 59),
            is_highlighter: false,
            note_pos: (100.0, 50.0),
            note_size: 28.0,
            note_text: "Note (a\\b)\nLine 2".to_string(),
            note_date: "D:20261206120000Z".to_string(),
            box_size: annot::DEFAULT_TEXTBOX_SIZE_PT,
            text_color: annot::DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: annot::DEFAULT_TEXTBOX_FONT_PT,
        };
        let (ap, dict) = build_annot_objects(&note, meta, (5, 0), 77, "D:20261206120000Z");
        let ap_str = std::str::from_utf8(&ap).unwrap_or("");
        let dict_str = std::str::from_utf8(&dict).unwrap_or("");
        assert!(dict_str.contains("/Subtype /Text"));
        assert!(dict_str.contains("/Name /Comment"));
        assert!(dict_str.contains("/F 28"));
        assert!(dict_str.contains("/Open false"));
        assert!(dict_str.contains("/Rect [140.000 742.000 168.000 770.000]"));
        assert!(dict_str.contains("/Contents (Note \\(a\\\\b\\)\nLine 2)"));
        assert!(ap_str.contains("/BBox [140.000 742.000 168.000 770.000]"));

        // Non-ASCII uses UTF-16BE with FEFF BOM.
        let uni = encode_pdf_text_string("नमस्ते નમસ્તે");
        assert!(uni.starts_with(&[b'(', 0xFE, 0xFF]));
        assert!(uni.ends_with(b")"));
    }

    #[test]
    fn builds_freetext_dict_and_ap_for_ascii_and_unicode() {
        let meta = PagePdfMeta { crop_box: (0.0, 0.0, 600.0, 800.0), rotate_deg: 0 };
        let mut tb = Annotation {
            id: 4,
            pdf_ref: None,
            state: AnnotState::New,
            page: 0,
            kind: AnnotKind::TextBox,
            quads: Vec::new(),
            strokes: Vec::new(),
            thickness: 1.0,
            color: Color::rgb(255, 249, 196),
            is_highlighter: false,
            note_pos: (50.0, 100.0),
            note_size: 20.0,
            note_text: "Hello FreeText box".to_string(),
            note_date: "D:20261214100000Z".to_string(),
            box_size: (180.0, 60.0),
            text_color: Color::rgb(10, 20, 30),
            no_fill: false,
            no_border: false,
            font_size: 12.0,
        };
        let (ap, dict) = build_annot_objects(&tb, meta, (3, 0), 88, "D:20261214100000Z");
        let ap_str = std::str::from_utf8(&ap).unwrap();
        let dict_str = std::str::from_utf8(&dict).unwrap();
        assert!(dict_str.contains("/Subtype /FreeText"));
        assert!(dict_str.contains("/Q 0"));
        assert!(dict_str.contains("/F 4"));
        assert!(dict_str.contains("/DA (/Helv 12.0 Tf"));
        assert!(ap_str.contains("/BaseFont /Helvetica"));
        assert!(ap_str.contains("(Hello FreeText box) Tj"));

        // Non-ASCII (Hindi + Gujarati) embeds a 2x Flate RGB inline image.
        tb.note_text = "हिन्दी ગુજરાતી".to_string();
        let (uap, udict) = build_annot_objects(&tb, meta, (3, 0), 89, "D:20261214100000Z");
        assert!(udict.windows(2).any(|w| w == [0xFE, 0xFF]));
        assert!(uap.windows(6).any(|w| w == b"/F /Fl"));
    }
}
