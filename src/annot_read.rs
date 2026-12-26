use crate::annot::{self, AnnotKind, Color};
use crate::annot_pdf::PagePdfMeta;
use crate::document::TextBox;
use crate::outline;

const FLAG_HIDDEN: u32 = 1 << 1;
const FLAG_NO_VIEW: u32 = 1 << 5;

/// Annotation data loaded from a PDF page before insertion into `TabAnnotations`.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedAnnot {
    pub pdf_ref: Option<(u32, u16)>,
    pub page: usize,
    pub kind: AnnotKind,
    pub quads: Vec<TextBox>,
    pub strokes: Vec<Vec<(f32, f32)>>,
    pub thickness: f32,
    pub color: Color,
    pub is_highlighter: bool,
    pub note_pos: (f32, f32),
    pub note_size: f32,
    pub note_text: String,
    pub note_date: String,
    pub box_size: (f32, f32),
    pub text_color: Color,
    pub no_fill: bool,
    pub no_border: bool,
    pub font_size: f32,
}

/// Inverse of `annot_pdf::page_pt_to_pdf_user`: converts PDF user space `(ux, uy)` to
/// viewer page points (top-left origin with the page's own `/Rotate` applied).
pub fn pdf_user_to_page_pt(meta: PagePdfMeta, ux: f64, uy: f64) -> (f64, f64) {
    let (x0, y0, x1, y1) = meta.crop_box;
    match meta.rotate_deg % 360 {
        90 => (uy - y0, ux - x0),
        180 => (x1 - ux, uy - y0),
        270 => (y1 - uy, x1 - ux),
        _ => (ux - x0, y1 - uy),
    }
}

/// Parse an annotation `/Subtype` name into a managed `AnnotKind`.
pub fn parse_markup_subtype(name: &[u8]) -> Option<AnnotKind> {
    match name {
        b"Highlight" => Some(AnnotKind::Highlight),
        b"Underline" => Some(AnnotKind::Underline),
        b"StrikeOut" => Some(AnnotKind::StrikeOut),
        b"Squiggly" => Some(AnnotKind::Squiggly),
        b"Ink" => Some(AnnotKind::Ink),
        b"Text" => Some(AnnotKind::Note),
        b"FreeText" => Some(AnnotKind::TextBox),
        _ => None,
    }
}

/// Check whether PDF annotation flags hide the annotation from view (`Hidden` or `NoView`).
pub fn is_hidden_flag(flags: u32) -> bool {
    flags & (FLAG_HIDDEN | FLAG_NO_VIEW) != 0
}

/// Convert `/C` color components (Gray, RGB, or CMYK in `0.0..=1.0`) to `Color`,
/// using PDF-standard defaults (yellow for Highlight, red for others) if empty/unsupported.
pub fn parse_annot_color(components: &[f32], kind: AnnotKind) -> Color {
    let to_u8 = |v: f32| -> u8 { (v.clamp(0.0, 1.0) * 255.0).round() as u8 };
    match components {
        [g] => {
            let v = to_u8(*g);
            Color::rgb(v, v, v)
        }
        [r, g, b] => Color::rgb(to_u8(*r), to_u8(*g), to_u8(*b)),
        [c, m, y, k] => {
            let (c, m, y, k) = (c.clamp(0.0, 1.0), m.clamp(0.0, 1.0), y.clamp(0.0, 1.0), k.clamp(0.0, 1.0));
            let r = (1.0 - c) * (1.0 - k);
            let g = (1.0 - m) * (1.0 - k);
            let b = (1.0 - y) * (1.0 - k);
            Color::rgb(to_u8(r), to_u8(g), to_u8(b))
        }
        _ => match kind {
            AnnotKind::Highlight | AnnotKind::Note => Color::rgb(255, 235, 59),
            AnnotKind::Underline | AnnotKind::StrikeOut | AnnotKind::Squiggly => Color::rgb(239, 68, 68),
            AnnotKind::Ink => Color::rgb(0, 0, 0),
            AnnotKind::TextBox => annot::DEFAULT_TEXTBOX_FILL,
        },
    }
}

/// Convert a PDF `/Rect` `[x0, y0, x1, y1]` to unrotated top-left page points `(nx, ny)`.
pub fn note_pos_from_rect(meta: PagePdfMeta, rect: [f64; 4]) -> Option<(f32, f32)> {
    let corners = [
        pdf_user_to_page_pt(meta, rect[0], rect[1]),
        pdf_user_to_page_pt(meta, rect[2], rect[1]),
        pdf_user_to_page_pt(meta, rect[0], rect[3]),
        pdf_user_to_page_pt(meta, rect[2], rect[3]),
    ];
    let (mut min_x, mut min_y) = (f64::MAX, f64::MAX);
    for (x, y) in corners {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
    }
    Some((min_x as f32, min_y as f32))
}

/// Extract a sticky note icon size from `/Rect` width, clamped to `[12.0, 64.0]` points.
pub fn note_size_from_rect(rect: [f64; 4]) -> f32 {
    let w = (rect[2] - rect[0]).abs() as f32;
    if !w.is_finite() || w <= 0.0 {
        return annot::DEFAULT_NOTE_SIZE_PT;
    }
    annot::clamp_note_size_pt(w)
}

/// Convert a PDF `/FreeText` `/Rect` to viewer `(note_pos, box_size)` in page points.
pub fn freetext_rect_to_page(meta: PagePdfMeta, rect: [f64; 4]) -> ((f32, f32), (f32, f32)) {
    let (x0, y0) = pdf_user_to_page_pt(meta, rect[0], rect[1]);
    let (x1, y1) = pdf_user_to_page_pt(meta, rect[2], rect[3]);
    let left = x0.min(x1) as f32;
    let top = y0.min(y1) as f32;
    let w = (x1 - x0).abs().max(annot::MIN_TEXTBOX_W_PT as f64) as f32;
    let h = (y1 - y0).abs().max(annot::MIN_TEXTBOX_H_PT as f64) as f32;
    ((left, top), (w, h))
}

/// Format a PDF `/DA` string for a `/FreeText` annotation.
pub fn format_da_string(font_size: f32, text_color: Color) -> String {
    let sz = font_size.clamp(6.0, 72.0);
    let (r, g, b) = text_color.to_pdf_rgb();
    format!("/Helv {:.1} Tf {:.3} {:.3} {:.3} rg", sz, r, g, b)
}

/// Parse font size and text color from a PDF `/DA` string.
pub fn parse_da_string(da: &str) -> (f32, Color) {
    let tokens: Vec<&str> = da.split_whitespace().collect();
    let mut font_size = annot::DEFAULT_TEXTBOX_FONT_PT;
    let mut color = annot::DEFAULT_TEXTBOX_TEXT;
    for (i, &tok) in tokens.iter().enumerate() {
        if tok == "Tf" && i >= 1 {
            if let Ok(v) = tokens[i - 1].parse::<f32>() {
                if v.is_finite() {
                    font_size = v.clamp(6.0, 72.0);
                }
            }
        } else if tok == "rg" && i >= 3 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                tokens[i - 3].parse::<f64>(),
                tokens[i - 2].parse::<f64>(),
                tokens[i - 1].parse::<f64>(),
            ) {
                color = parse_annot_color(&[r as f32, g as f32, b as f32], AnnotKind::TextBox);
            }
        } else if tok == "g" && i >= 1 {
            if let Ok(gray) = tokens[i - 1].parse::<f64>() {
                color = parse_annot_color(&[gray as f32], AnnotKind::TextBox);
            }
        }
    }
    (font_size, color)
}

/// Decode PDF literal/string bytes (UTF-16BE, UTF-8 BOM, or PDFDocEncoding) normalizing newlines.
pub fn decode_pdf_text_bytes(raw: &[u8]) -> String {
    let decoded = outline::decode_pdf_text(raw);
    decoded.replace("\r\n", "\n").replace('\r', "\n")
}

/// Unescape raw PDF `( ... )` literal string bytes (for unit testing encoded `/Contents`) and decode.
#[cfg(test)]
pub fn decode_pdf_literal_for_test(literal: &[u8]) -> Option<String> {
    let inner = literal.strip_prefix(b"(")?.strip_suffix(b")")?;
    let mut bytes = Vec::with_capacity(inner.len());
    let mut i = 0usize;
    while i < inner.len() {
        if inner[i] == b'\\' && i + 1 < inner.len() {
            i += 1;
            match inner[i] {
                b'n' => bytes.push(b'\n'),
                b'r' => bytes.push(b'\r'),
                b't' => bytes.push(b'\t'),
                other => bytes.push(other),
            }
        } else {
            bytes.push(inner[i]);
        }
        i += 1;
    }
    Some(decode_pdf_text_bytes(&bytes))
}

/// Parse `/InkList` user-space paths into viewer page-point strokes (unrotated top-left).
pub fn parse_ink_strokes(meta: PagePdfMeta, raw_paths: &[Vec<f64>]) -> Vec<Vec<(f32, f32)>> {
    let mut strokes = Vec::with_capacity(raw_paths.len());
    for path in raw_paths {
        let mut pts = Vec::with_capacity(path.len() / 2);
        for pair in path.chunks_exact(2) {
            if pair[0].is_finite() && pair[1].is_finite() {
                let (px, py) = pdf_user_to_page_pt(meta, pair[0], pair[1]);
                pts.push((px as f32, py as f32));
            }
        }
        if !pts.is_empty() {
            strokes.push(pts);
        }
    }
    strokes
}

/// Extract Ink stroke thickness in points from `/BS /W` or `/Border`, defaulting to 1.0 pt.
pub fn parse_ink_thickness(bs_width: Option<f32>, border: &[f32]) -> f32 {
    if let Some(w) = bs_width.filter(|w| w.is_finite() && *w > 0.0) {
        return w;
    }
    if let Some(&w) = border.get(2).filter(|&&w| w.is_finite() && w > 0.0) {
        return w;
    }
    1.0
}

/// An Ink annotation with `/CA < 1.0` is treated as a freehand highlighter stroke.
pub fn parse_ink_highlighter(ca: Option<f32>) -> bool {
    ca.is_some_and(|v| v.is_finite() && v < 1.0)
}

/// Convert raw `/QuadPoints` (`8*N` PDF user-space floats in any corner order) into normalized
/// page-point `TextBox`es, falling back to `/Rect` (`[x0, y0, x1, y1]`) if QuadPoints are absent.
pub fn quads_or_rect_to_boxes(
    meta: PagePdfMeta,
    quad_coords: &[f64],
    rect: Option<[f64; 4]>,
) -> Vec<TextBox> {
    let mut boxes = Vec::new();
    for chunk in quad_coords.chunks_exact(8) {
        let pts = [
            pdf_user_to_page_pt(meta, chunk[0], chunk[1]),
            pdf_user_to_page_pt(meta, chunk[2], chunk[3]),
            pdf_user_to_page_pt(meta, chunk[4], chunk[5]),
            pdf_user_to_page_pt(meta, chunk[6], chunk[7]),
        ];
        if let Some(bx) = normalize_quad_pts(&pts) {
            boxes.push(bx);
        }
    }
    if boxes.is_empty()
        && let Some([rx0, ry0, rx1, ry1]) = rect
    {
        let pts = [
            pdf_user_to_page_pt(meta, rx0, ry0),
            pdf_user_to_page_pt(meta, rx1, ry0),
            pdf_user_to_page_pt(meta, rx0, ry1),
            pdf_user_to_page_pt(meta, rx1, ry1),
        ];
        if let Some(bx) = normalize_quad_pts(&pts) {
            boxes.push(bx);
        }
    }
    boxes
}

fn normalize_quad_pts(pts: &[(f64, f64); 4]) -> Option<TextBox> {
    let (mut min_x, mut min_y) = (f64::MAX, f64::MAX);
    let (mut max_x, mut max_y) = (f64::MIN, f64::MIN);
    for &(x, y) in pts {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    let w = (max_x - min_x) as f32;
    let h = (max_y - min_y) as f32;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some(TextBox { x: min_x as f32, y: min_y as f32, width: w, height: h })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annot_pdf::page_pt_to_pdf_user;

    #[test]
    fn inverts_c2_coordinates_for_all_rotations_and_offset_mediabox() {
        let crop_box = (120.0, 80.0, 720.0, 920.0);
        for rot in [0u16, 90, 180, 270] {
            let meta = PagePdfMeta { crop_box, rotate_deg: rot };
            for (sx, sy) in [(0.0, 0.0), (45.25, 190.5), (410.0, 620.0)] {
                let (ux, uy) = page_pt_to_pdf_user(meta, sx, sy);
                let (rx, ry) = pdf_user_to_page_pt(meta, ux, uy);
                assert!((rx - sx).abs() < 1e-6, "rot={rot}");
                assert!((ry - sy).abs() < 1e-6, "rot={rot}");
            }
        }
    }

    #[test]
    fn normalizes_both_quadpoints_orders_and_falls_back_to_rect() {
        let meta = PagePdfMeta { crop_box: (50.0, 100.0, 650.0, 900.0), rotate_deg: 0 };
        // Page-point box (20, 30, 100, 15) -> user x in [70, 170], y in [855, 870].
        // Adobe/Chrome order: TL, TR, BL, BR
        let adobe = [70.0, 870.0, 170.0, 870.0, 70.0, 855.0, 170.0, 855.0];
        // PDF spec CCW order: BL, BR, TR, TL
        let spec_ccw = [70.0, 855.0, 170.0, 855.0, 170.0, 870.0, 70.0, 870.0];
        let b1 = quads_or_rect_to_boxes(meta, &adobe, None);
        let b2 = quads_or_rect_to_boxes(meta, &spec_ccw, None);
        let expected = vec![TextBox { x: 20.0, y: 30.0, width: 100.0, height: 15.0 }];
        assert_eq!(b1, expected);
        assert_eq!(b2, expected);

        // Missing QuadPoints -> falls back to /Rect
        let fallback = quads_or_rect_to_boxes(meta, &[], Some([70.0, 855.0, 170.0, 870.0]));
        assert_eq!(fallback, expected);
    }

    #[test]
    fn converts_gray_rgb_cmyk_and_missing_colors_and_checks_flags() {
        assert_eq!(parse_annot_color(&[0.5], AnnotKind::Underline), Color::rgb(128, 128, 128));
        assert_eq!(parse_annot_color(&[1.0, 0.0, 0.5], AnnotKind::Highlight), Color::rgb(255, 0, 128));
        assert_eq!(parse_annot_color(&[1.0, 0.0, 0.0, 0.0], AnnotKind::Highlight), Color::rgb(0, 255, 255));
        assert_eq!(parse_annot_color(&[], AnnotKind::Highlight), Color::rgb(255, 235, 59));
        assert_eq!(parse_annot_color(&[], AnnotKind::StrikeOut), Color::rgb(239, 68, 68));
        assert_eq!(parse_annot_color(&[], AnnotKind::Ink), Color::rgb(0, 0, 0));
        assert!(is_hidden_flag(2));
        assert!(is_hidden_flag(32));
        assert!(!is_hidden_flag(4));
    }

    #[test]
    fn parses_ink_strokes_and_thickness_with_defaults() {
        let meta = PagePdfMeta { crop_box: (0.0, 0.0, 612.0, 792.0), rotate_deg: 0 };
        let strokes = parse_ink_strokes(meta, &[vec![100.0, 700.0, 150.0, 650.0]]);
        assert_eq!(strokes, vec![vec![(100.0, 92.0), (150.0, 142.0)]]);
        assert_eq!(parse_ink_thickness(Some(3.5), &[0.0, 0.0, 1.0]), 3.5);
        assert_eq!(parse_ink_thickness(None, &[0.0, 0.0, 2.5]), 2.5);
        assert_eq!(parse_ink_thickness(None, &[]), 1.0);
        assert!(!parse_ink_highlighter(None));
        assert!(!parse_ink_highlighter(Some(1.0)));
        assert!(parse_ink_highlighter(Some(0.4)));
    }

    #[test]
    fn encodes_decodes_pdf_strings_and_inverts_rotated_note_rects() {
        use crate::annot_pdf::{encode_pdf_text_string, note_pdf_rect};

        for s in [
            "Simple note",
            "With (parens) and \\backslash\\",
            "Line 1\nLine 2\nLine 3",
            "हिन्दी पाठ (Hindi)",
            "ગુજરાતી લખાણ (Gujarati) \\ test\nબીજી લીટી",
        ] {
            let encoded = encode_pdf_text_string(s);
            assert_eq!(decode_pdf_literal_for_test(&encoded).as_deref(), Some(s), "failed on {s:?}");
        }

        let crop_box = (50.0, 80.0, 650.0, 880.0);
        for rot in [0u16, 90, 180, 270] {
            let meta = PagePdfMeta { crop_box, rotate_deg: rot };
            for size in [14.0f32, 20.0, 28.0, 40.0] {
                let rect = note_pdf_rect(meta, (123.5, 245.25), size);
                let pos = note_pos_from_rect(meta, [rect.0, rect.1, rect.2, rect.3]);
                let loaded_size = note_size_from_rect([rect.0, rect.1, rect.2, rect.3]);
                assert!(pos.is_some());
                assert!((loaded_size - size).abs() < 1e-3, "rot={rot} size={size} got={loaded_size}");
                if let Some((nx, ny)) = pos {
                    assert!((nx - 123.5).abs() < 1e-3, "rot={rot} nx={nx}");
                    assert!((ny - 245.25).abs() < 1e-3, "rot={rot} ny={ny}");
                }
            }
        }
        // Loaded non-preset size stays preserved (no snapping) and clamps to [12.0, 64.0].
        assert_eq!(note_size_from_rect([0.0, 0.0, 6.0, 6.0]), 10.0);
        assert_eq!(note_size_from_rect([0.0, 0.0, 25.0, 25.0]), 25.0);
        assert_eq!(note_size_from_rect([0.0, 0.0, 120.0, 120.0]), 120.0);
        assert_eq!(note_size_from_rect([0.0, 0.0, 400.0, 400.0]), 300.0);
    }

    #[test]
    fn da_string_roundtrips_and_freetext_rect_converts() {
        let da = format_da_string(14.0, Color::rgb(255, 0, 128));
        let (sz, col) = parse_da_string(&da);
        assert_eq!(sz, 14.0);
        assert_eq!(col, Color::rgb(255, 0, 128));
        assert_eq!(parse_da_string("0.5 g /F1 9 Tf"), (9.0, Color::rgb(128, 128, 128)));

        let meta = PagePdfMeta { crop_box: (0.0, 0.0, 600.0, 800.0), rotate_deg: 90 };
        let (pos, bsz) = freetext_rect_to_page(meta, [100.0, 200.0, 220.0, 260.0]);
        assert!(bsz.0 >= annot::MIN_TEXTBOX_W_PT && bsz.1 >= annot::MIN_TEXTBOX_H_PT);
        assert!(pos.0 >= 0.0 && pos.1 >= 0.0);
    }
}
