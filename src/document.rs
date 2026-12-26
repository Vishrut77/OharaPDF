use std::path::Path;

use crate::annot::Annotation;
use crate::annot_read::LoadedAnnot;
use crate::flow_layout::TextViewSettings;
use crate::outline::OutlineItem;

/// A rendered page bitmap in RGBA8 bytes (`[r, g, b, a]` per pixel).
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Axis-aligned rectangle in unzoomed, unrotated page points (origin at top-left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// One Unicode character extracted from a page along with its line index and bounding box.
#[derive(Clone, Copy, Debug)]
pub struct TextChar {
    pub ch: char,
    pub line: usize,
    pub box_pts: TextBox,
}

/// Extracted text of one PDF page in reading order with spaces and line breaks.
#[derive(Clone, Debug, Default)]
pub struct PageText {
    pub chars: Vec<TextChar>,
}

impl PageText {
    /// Return the page text as a plain String (for testing and inspection).
    pub fn as_string(&self) -> String {
        self.chars.iter().map(|c| c.ch).collect()
    }
}

/// Normalize a clockwise angle step (`0, 90, 180, 270`) after adding `delta_deg`.
pub fn step_rotation(rotation: u16, delta_deg: i32) -> u16 {
    let steps = (rotation as i32 + delta_deg).rem_euclid(360) / 90;
    (steps * 90) as u16
}

/// Return `(width, height)` after rotating a page clockwise by `0, 90, 180, 270` degrees.
pub fn rotated_size(width: f32, height: f32, rotation: u16) -> (f32, f32) {
    match rotation % 360 {
        90 | 270 => (height, width),
        _ => (width, height),
    }
}

/// Transform a point `(x, y)` inside `(width, height)` by a clockwise `0, 90, 180, 270` rotation.
#[allow(dead_code)]
pub fn rotate_point(width: f64, height: f64, x: f64, y: f64, rotation: u16) -> (f64, f64) {
    let [a, b, c, d, e, f] = rotation_coeffs(width, height, rotation);
    (a * x + c * y + e, b * x + d * y + f)
}

/// Affine matrix `[a, b, c, d, e, f]` mapping unrotated `[0, width] x [0, height]` y-down coordinates
/// into the rotated box for `0, 90, 180, 270` clockwise degrees.
pub fn rotation_coeffs(width: f64, height: f64, rotation: u16) -> [f64; 6] {
    match rotation % 360 {
        90 => [0.0, 1.0, -1.0, 0.0, height, 0.0],
        180 => [-1.0, 0.0, 0.0, -1.0, width, height],
        270 => [0.0, -1.0, 1.0, 0.0, 0.0, width],
        _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    }
}

/// Factory passed to a background thread to build a Document without re-reading the file.
pub type SearchDocFactory = Box<dyn FnOnce() -> Result<Box<dyn Document>, String> + Send>;

/// Destination of a clickable hyperlink or internal heading anchor in a document page.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    Url(String),
    Internal { page: usize, y_pt: f32 },
    OpenFile(std::path::PathBuf),
}

/// Abstract PDF document interface so rendering backends can be swapped later.
pub trait Document {
    fn page_count(&self) -> usize;
    fn supports_text(&self) -> bool {
        true
    }
    fn supports_annotations(&self) -> bool {
        true
    }
    fn text_settings(&self) -> Option<TextViewSettings> {
        None
    }
    fn page_start_char(&self, _page: usize) -> Option<u32> {
        None
    }
    fn char_offset_at(&self, _page: usize, _offset_pt: f32) -> Option<u32> {
        None
    }
    fn page_for_char(&self, _char_offset: u32) -> Option<(usize, f32)> {
        None
    }
    fn page_pos_at(&self, page: usize, offset_pt: f32) -> Option<(u16, u32)> {
        self.char_offset_at(page, offset_pt).map(|off| (0, off))
    }
    fn page_for_pos(&self, _chapter: u16, char_offset: u32) -> Option<(usize, f32)> {
        self.page_for_char(char_offset)
    }
    fn display_title(&self) -> Option<&str> {
        None
    }
    fn is_epub(&self) -> bool {
        false
    }
    fn repaginate_doc(&self, _settings: TextViewSettings) -> Result<Option<Box<dyn Document>>, String> {
        Ok(None)
    }
    fn link_at(&self, _page: usize, _x_pt: f32, _y_pt: f32) -> Option<LinkTarget> {
        None
    }
    fn link_hover_at(&self, _page: usize, _x_pt: f32, _y_pt: f32) -> Option<(String, TextBox)> {
        None
    }
    fn page_size(&self, page: usize, rotation: u16) -> (f32, f32);
    fn page_text(&self, page: usize) -> Result<PageText, String>;
    fn page_markups(&self, _page: usize) -> Vec<LoadedAnnot> {
        Vec::new()
    }
    fn outline_children(&self, _parent_first: Option<(u32, i32)>, _depth: u16) -> Vec<OutlineItem> {
        Vec::new()
    }
    fn outline_heading_for_page(&self, _page: usize) -> Option<String> {
        None
    }
    fn has_outline(&self) -> bool {
        false
    }
    fn clone_search_doc(&self) -> Option<SearchDocFactory> {
        None
    }

    fn clone_pdf_backing(&self) -> Option<std::sync::Arc<crate::hayro_backend::PdfBacking>> {
        None
    }

    fn page_form_fields(&self, _page: usize) -> Vec<crate::acroform::FormField> {
        Vec::new()
    }

    fn save_with_forms(
        &self,
        _annots: &[crate::annot::Annotation],
        _forms: &[crate::acroform::FormField],
        _target: &std::path::Path,
    ) -> Result<Vec<usize>, String> {
        Err("Saving is not supported for this document type.".to_string())
    }
    fn pdf_data(&self) -> Option<hayro::hayro_syntax::PdfData> {
        None
    }
    #[cfg(feature = "memstats")]
    fn memstats_renders_since_reset(&self) -> usize {
        0
    }
    #[allow(dead_code)]
    fn render_page(&self, page: usize, zoom: f32, rotation: u16) -> Result<Bitmap, String>;
    #[allow(clippy::too_many_arguments)]
    fn render_region(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        skip_annotations: &[(u32, i32)],
    ) -> Result<Bitmap, String>;
    fn save_incremental_to_temp(&self, _annots: &[Annotation], _tmp_path: &Path) -> Result<Vec<usize>, String> {
        Err("Saving is not supported by this backend.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{rotate_point, rotated_size, step_rotation};

    #[test]
    fn rotation_steps_wrap_around() {
        assert_eq!(step_rotation(0, 90), 90);
        assert_eq!(step_rotation(90, 90), 180);
        assert_eq!(step_rotation(180, 90), 270);
        assert_eq!(step_rotation(270, 90), 0);
        assert_eq!(step_rotation(0, -90), 270);
        assert_eq!(step_rotation(270, -90), 180);
    }

    #[test]
    fn rotated_sizes_swap_at_90_and_270() {
        assert_eq!(rotated_size(600.0, 800.0, 0), (600.0, 800.0));
        assert_eq!(rotated_size(600.0, 800.0, 90), (800.0, 600.0));
        assert_eq!(rotated_size(600.0, 800.0, 180), (600.0, 800.0));
        assert_eq!(rotated_size(600.0, 800.0, 270), (800.0, 600.0));
    }

    #[test]
    fn rotated_positions_match_clockwise_corners() {
        let (w, h) = (100.0, 200.0);
        // Top-left (0, 0) and top-right (100, 0) across all four rotations.
        assert_eq!(rotate_point(w, h, 0.0, 0.0, 0), (0.0, 0.0));
        assert_eq!(rotate_point(w, h, 10.0, 20.0, 0), (10.0, 20.0));

        assert_eq!(rotate_point(w, h, 0.0, 0.0, 90), (200.0, 0.0));
        assert_eq!(rotate_point(w, h, 100.0, 0.0, 90), (200.0, 100.0));
        assert_eq!(rotate_point(w, h, 10.0, 20.0, 90), (180.0, 10.0));

        assert_eq!(rotate_point(w, h, 0.0, 0.0, 180), (100.0, 200.0));
        assert_eq!(rotate_point(w, h, 10.0, 20.0, 180), (90.0, 180.0));

        assert_eq!(rotate_point(w, h, 0.0, 0.0, 270), (0.0, 100.0));
        assert_eq!(rotate_point(w, h, 100.0, 0.0, 270), (0.0, 0.0));
        assert_eq!(rotate_point(w, h, 10.0, 20.0, 270), (20.0, 90.0));
    }
}
