use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::{
    ClipPath, Context, Device, DrawMode, DrawProps, Image, InterpreterCache, InterpreterSettings,
    SoftMask, TransformExt, interpret_page,
};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::{BezPath, Point, Rect};

use crate::document::{PageText, TextBox, TextChar};

#[derive(Clone, Copy)]
struct RawGlyph {
    ch: char,
    box_pts: TextBox,
    y_center: f32,
}

struct TextCollector {
    glyphs: Vec<RawGlyph>,
    last_fill: Option<([f64; 6], usize)>,
}

impl TextCollector {
    fn new() -> Self {
        Self { glyphs: Vec::new(), last_fill: None }
    }

    fn push_glyph(&mut self, ch: char, box_pts: TextBox) {
        if let Some(prev) = self.glyphs.last() {
            let tol_x = prev.box_pts.width.max(1.0) * 0.25;
            let tol_y = prev.box_pts.height.max(1.0) * 0.25;
            if prev.ch == ch
                && (prev.box_pts.x - box_pts.x).abs() < tol_x
                && (prev.box_pts.y - box_pts.y).abs() < tol_y
            {
                return;
            }
        }
        self.glyphs.push(RawGlyph {
            ch,
            box_pts,
            y_center: box_pts.y + box_pts.height * 0.5,
        });
    }
}

impl<'a> Device<'a> for TextCollector {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: hayro::hayro_interpret::BlendMode) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: hayro::hayro_interpret::ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, draw_mode: &DrawMode) {
        let coeffs = props.transform.as_coeffs();
        let count = glyph_run.glyphs().len();
        match draw_mode {
            DrawMode::Fill(_) => self.last_fill = Some((coeffs, count)),
            DrawMode::Stroke(_) if self.last_fill == Some((coeffs, count)) => {
                self.last_fill = None;
                return;
            }
            _ => self.last_fill = None,
        }

        for pg in glyph_run.glyphs() {
            let Some(uni) = pg.as_unicode() else { continue };
            let adv = glyph_advance(pg).max(1.0) as f64;
            let full = props.transform * pg.transform();
            let bbox = full.transform_rect_bbox(Rect::new(0.0, -200.0, adv, 800.0));
            let p0 = full * Point::new(0.0, 0.0);
            let p1 = full * Point::new(adv, 0.0);
            let dir_x = p1.x - p0.x;
            let dir_y = p1.y - p0.y;
            collect_unicode_chars(self, &uni, bbox, dir_x, dir_y);
        }
    }
}

/// Extract all characters and line breaks of one PDF page in top-left page points.
pub fn extract_page_text(page: &Page<'_>) -> PageText {
    let (w, h) = page.render_dimensions();
    let target = Rect::new(0.0, 0.0, w as f64, h as f64);
    let cache = InterpreterCache::new();
    let settings = InterpreterSettings::default();
    let mut ctx = Context::new(
        page.initial_transform(true).to_kurbo(),
        target,
        &cache,
        page.xref(),
        settings,
    );
    let mut collector = TextCollector::new();
    interpret_page(page, &mut ctx, &mut collector);
    drop(ctx);
    drop(cache);
    build_page_text(collector.glyphs)
}

fn glyph_advance(pg: &Glyph<'_>) -> f32 {
    match pg {
        Glyph::Outline(g) => g.advance_width().unwrap_or(500.0),
        Glyph::Type3(g) => g.advance_width().unwrap_or(500.0),
    }
}

fn collect_unicode_chars(collector: &mut TextCollector, uni: &BfString, bbox: Rect, dir_x: f64, dir_y: f64) {
    let mut buf = [0u8; 4];
    let s: &str = match uni {
        BfString::Char(c) => c.encode_utf8(&mut buf),
        BfString::String(s) => s.as_str(),
    };
    let chars: Vec<char> = s.chars().filter(|&c| c >= ' ').collect();
    let n = chars.len();
    if n == 0 {
        return;
    }

    let x0 = bbox.x0 as f32;
    let y0 = bbox.y0 as f32;
    let w = (bbox.width() as f32).max(0.5);
    let h = (bbox.height() as f32).max(0.5);
    let horizontal = dir_x.abs() >= dir_y.abs();

    for (i, ch) in chars.into_iter().enumerate() {
        let box_pts = if horizontal {
            let sw = w / n as f32;
            let idx = if dir_x >= 0.0 { i } else { n - 1 - i };
            TextBox { x: x0 + sw * idx as f32, y: y0, width: sw, height: h }
        } else {
            let sh = h / n as f32;
            let idx = if dir_y >= 0.0 { i } else { n - 1 - i };
            TextBox { x: x0, y: y0 + sh * idx as f32, width: w, height: sh }
        };
        collector.push_glyph(ch, box_pts);
    }
}

struct LineGroup {
    y_center: f32,
    avg_h: f32,
    glyphs: Vec<RawGlyph>,
}

fn build_page_text(raw: Vec<RawGlyph>) -> PageText {
    if raw.is_empty() {
        return PageText::default();
    }

    let mut lines: Vec<LineGroup> = Vec::new();
    for g in raw {
        if let Some(line) = lines.iter_mut().rev().find(|l| {
            let tol = l.avg_h.max(g.box_pts.height) * 0.45;
            (l.y_center - g.y_center).abs() <= tol
        }) {
            let n = line.glyphs.len() as f32;
            line.y_center = (line.y_center * n + g.y_center) / (n + 1.0);
            line.avg_h = (line.avg_h * n + g.box_pts.height) / (n + 1.0);
            line.glyphs.push(g);
        } else {
            lines.push(LineGroup { y_center: g.y_center, avg_h: g.box_pts.height, glyphs: vec![g] });
        }
    }

    lines.retain(|l| l.glyphs.iter().any(|g| !g.ch.is_whitespace()));
    if lines.is_empty() {
        return PageText::default();
    }
    lines.sort_by(|a, b| a.y_center.total_cmp(&b.y_center));
    let mut out = Vec::new();
    for (line_idx, mut line) in lines.into_iter().enumerate() {
        if line_idx > 0 {
            let anchor = out.last().map(|c: &TextChar| c.box_pts).unwrap_or(TextBox {
                x: 0.0, y: 0.0, width: 0.0, height: 0.0,
            });
            out.push(TextChar {
                ch: '\n',
                line: line_idx - 1,
                box_pts: TextBox { x: anchor.x + anchor.width, y: anchor.y, width: 0.0, height: anchor.height },
            });
        }
        emit_line(&mut out, line_idx, line.avg_h, &mut line.glyphs);
    }
    PageText { chars: out }
}

fn emit_line(out: &mut Vec<TextChar>, line_idx: usize, avg_h: f32, glyphs: &mut [RawGlyph]) {
    glyphs.sort_by(|a, b| a.box_pts.x.total_cmp(&b.box_pts.x));
    let Some(first) = glyphs.iter().position(|g| !g.ch.is_whitespace()) else { return };
    let Some(last) = glyphs.iter().rposition(|g| !g.ch.is_whitespace()) else { return };
    let space_gap = avg_h * 0.22;
    let mut prev: Option<RawGlyph> = None;
    let mut pending_ws: Option<TextBox> = None;

    for &g in &glyphs[first..=last] {
        if g.ch.is_whitespace() {
            pending_ws = Some(match pending_ws {
                Some(b) => union_box(b, g.box_pts),
                None => g.box_pts,
            });
            continue;
        }
        if let Some(p) = prev {
            if let Some(ws_box) = pending_ws.take() {
                out.push(TextChar { ch: ' ', line: line_idx, box_pts: ws_box });
            } else {
                let prev_end = p.box_pts.x + p.box_pts.width;
                let gap = g.box_pts.x - prev_end;
                if gap > space_gap {
                    out.push(TextChar {
                        ch: ' ',
                        line: line_idx,
                        box_pts: TextBox { x: prev_end, y: p.box_pts.y, width: gap, height: p.box_pts.height },
                    });
                }
            }
        } else {
            pending_ws = None;
        }
        out.push(TextChar { ch: g.ch, line: line_idx, box_pts: g.box_pts });
        prev = Some(g);
    }
}

fn union_box(a: TextBox, b: TextBox) -> TextBox {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    TextBox { x: x0, y: y0, width: (x1 - x0).max(0.0), height: (y1 - y0).max(0.0) }
}

#[cfg(test)]
mod tests {
    use super::{RawGlyph, build_page_text};
    use crate::document::TextBox;

    fn rg(ch: char, x: f32, y: f32) -> RawGlyph {
        RawGlyph {
            ch,
            box_pts: TextBox { x, y, width: 8.0, height: 12.0 },
            y_center: y + 6.0,
        }
    }

    #[test]
    fn drops_space_only_lines_and_collapses_multi_spaces() {
        let glyphs = vec![
            rg(' ', 72.0, 20.0),
            rg(' ', 80.0, 20.0),
            rg('A', 72.0, 50.0),
            rg(' ', 80.0, 50.0),
            rg(' ', 88.0, 50.0),
            rg(' ', 96.0, 50.0),
            rg('B', 104.0, 50.0),
            rg(' ', 112.0, 50.0),
            rg(' ', 72.0, 80.0),
        ];
        let pt = build_page_text(glyphs);
        let s: String = pt.chars.iter().map(|c| c.ch).collect();
        assert_eq!(s, "A B");
        assert!(pt.chars.iter().all(|c| c.line == 0));
    }
}
