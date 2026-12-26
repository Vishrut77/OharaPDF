use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::dwrite_text::TextRunStyle;
use crate::flow_layout::{
    Block, BlockIndent, CONTENT_HEIGHT_PT, CONTENT_WIDTH_PT, DEFAULT_BODY_PT, DEFAULT_MONO_PT,
    Inline, ListMarker, TableAlign,
};
use crate::image_doc;

const COLOR_BODY: u32 = 0x001E_1E1E;
const COLOR_QUOTE: u32 = 0x0052_5252;
const COLOR_HTML: u32 = 0x0066_6666;
const COLOR_LINK: u32 = 0x0009_69DA;
const COLOR_CODE_TEXT: u32 = 0x0024_2424;

const ALLOWED_LOCAL_EXTS: [&str; 6] = ["md", "markdown", "txt", "log", "nfo", "pdf"];
const HEADING_SIZES_AT_DEFAULT: [f32; 6] = [24.0, 19.0, 16.0, 14.0, 12.0, 11.0];

/// Safe classification of a clicked or hovered Markdown link destination.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClassifiedLink {
    ExternalUrl(String),
    Anchor(String),
    LocalDoc(PathBuf),
    Blocked,
}

/// Output of parsing one Markdown document into shared flowing blocks.
pub struct ParsedMarkdown {
    pub blocks: Vec<Block>,
    pub base_dir: Option<PathBuf>,
}

/// Return `true` when `path` has a Markdown extension (`.md` or `.markdown`).
pub fn is_markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
}

/// Compute GitHub-style heading slug (`lowercase`, spaces -> `-`, punctuation stripped).
pub fn github_slug(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    for ch in title.chars() {
        if ch == ' ' {
            out.push('-');
        } else if ch == '-' || ch == '_' {
            out.push(ch);
        } else if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

/// Classify a Markdown link URL strictly for safe click/hover handling.
pub fn classify_link(href: &str, base_dir: Option<&Path>) -> ClassifiedLink {
    let s = href.trim();
    if s.is_empty() || s.starts_with("//") {
        return ClassifiedLink::Blocked;
    }
    if let Some(frag) = s.strip_prefix('#') {
        let anchor = frag.trim().to_lowercase();
        return if anchor.is_empty() { ClassifiedLink::Blocked } else { ClassifiedLink::Anchor(anchor) };
    }
    if let Some(scheme) = extract_ascii_scheme(s) {
        return match scheme.as_str() {
            "http" | "https" if s[scheme.len()..].starts_with("://") => ClassifiedLink::ExternalUrl(s.to_string()),
            "mailto" if s.len() > "mailto:".len() => ClassifiedLink::ExternalUrl(s.to_string()),
            _ => ClassifiedLink::Blocked,
        };
    }
    // Block Windows drive letters (e.g. `C:\foo.exe`) or rooted paths (`\foo`).
    let bytes = s.as_bytes();
    if (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || bytes[0] == b'\\' || bytes[0] == b'/' {
        return ClassifiedLink::Blocked;
    }
    let clean_rel = s.split(['#', '?']).next().unwrap_or("");
    let decoded = simple_percent_decode(clean_rel);
    let rel_path = Path::new(&decoded);
    let Some(ext) = rel_path.extension().and_then(|e| e.to_str()) else {
        return ClassifiedLink::Blocked;
    };
    if !ALLOWED_LOCAL_EXTS.contains(&ext.to_ascii_lowercase().as_str()) {
        return ClassifiedLink::Blocked;
    }
    let joined = match base_dir {
        Some(dir) => normalize_joined_path(dir, rel_path),
        None => normalize_joined_path(Path::new("."), rel_path),
    };
    ClassifiedLink::LocalDoc(joined)
}

fn extract_ascii_scheme(s: &str) -> Option<String> {
    let colon = s.find(':')?;
    let slash = s.find(['/', '\\', '?', '#']).unwrap_or(s.len());
    if colon == 0 || colon >= slash {
        return None;
    }
    let prefix = &s[..colon];
    if prefix.len() == 1 && prefix.as_bytes()[0].is_ascii_alphabetic() {
        return None; // Windows drive letter handled separately.
    }
    if prefix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some(prefix.to_ascii_lowercase())
    } else {
        None
    }
}

fn simple_percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn normalize_joined_path(base: &Path, rel: &Path) -> PathBuf {
    let mut out = base.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(p) => out.push(p),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// Extract optional leading YAML front matter block (`---` ... `---`/`...`) returning `(front_matter, body_str)`.
pub fn split_front_matter(src: &str) -> (Option<String>, &str) {
    let normalized_start = src.strip_prefix('\u{FEFF}').unwrap_or(src);
    let Some(rest) = normalized_start.strip_prefix("---\r\n").or_else(|| normalized_start.strip_prefix("---\n")) else {
        return (None, normalized_start);
    };
    let mut pos = 0usize;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed == "---" || trimmed == "..." {
            let fm = rest[..pos].trim_end_matches(&['\r', '\n'][..]).to_string();
            let after = &rest[pos + line.len()..];
            return (Some(fm), after);
        }
        pos += line.len();
    }
    (None, normalized_start)
}

/// Parse decoded Markdown text into flowing blocks, resolving relative images against `base_dir`.
pub fn parse_markdown_str(src: &str, base_dir: Option<&Path>, body_size_pt: f32) -> ParsedMarkdown {
    let (front_matter, body) = split_front_matter(src);
    let mut ctx = ParseCtx::new(base_dir, body_size_pt);
    if let Some(fm) = front_matter {
        if !fm.is_empty() {
            let chars = fm.chars().count() as u32;
            ctx.blocks.push(Block::CodeBlock {
                text: fm,
                is_front_matter: true,
                indent: BlockIndent::default(),
                char_start: ctx.char_cursor,
            });
            ctx.char_cursor += chars.saturating_add(1);
        }
    }
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    for ev in Parser::new_ext(body, opts) {
        ctx.handle_event(ev);
    }
    ctx.flush_pending_text();
    ParsedMarkdown {
        blocks: ctx.blocks,
        base_dir: base_dir.map(Path::to_path_buf),
    }
}

struct ListState {
    ordered: bool,
    next_num: u64,
    first_block_in_item: bool,
    pending_task: Option<bool>,
}

struct TableBuild {
    alignments: Vec<TableAlign>,
    headers: Vec<Vec<Inline>>,
    rows: Vec<Vec<Vec<Inline>>>,
    cur_row: Vec<Vec<Inline>>,
    in_head: bool,
    in_cell: bool,
}

struct ImageBuild {
    src: String,
    alt: String,
}

struct ParseCtx<'a> {
    base_dir: Option<&'a Path>,
    body_size_pt: f32,
    blocks: Vec<Block>,
    char_cursor: u32,
    quote_depth: u16,
    overflow_quote: usize,
    list_stack: Vec<ListState>,
    overflow_list: usize,
    bold_depth: u16,
    italic_depth: u16,
    strike_depth: u16,
    link_url: Option<String>,
    heading: Option<(u8, Vec<Inline>)>,
    code_buf: Option<String>,
    table: Option<TableBuild>,
    image: Option<ImageBuild>,
    pending_inlines: Vec<Inline>,
    in_paragraph: bool,
    slug_counts: HashMap<String, usize>,
}

impl<'a> ParseCtx<'a> {
    fn new(base_dir: Option<&'a Path>, body_size_pt: f32) -> Self {
        Self {
            base_dir,
            body_size_pt: body_size_pt.clamp(6.0, 36.0),
            blocks: Vec::new(),
            char_cursor: 0,
            quote_depth: 0,
            overflow_quote: 0,
            list_stack: Vec::new(),
            overflow_list: 0,
            bold_depth: 0,
            italic_depth: 0,
            strike_depth: 0,
            link_url: None,
            heading: None,
            code_buf: None,
            table: None,
            image: None,
            pending_inlines: Vec::new(),
            in_paragraph: false,
            slug_counts: HashMap::new(),
        }
    }

    fn indent(&self) -> BlockIndent {
        BlockIndent { quote: self.quote_depth, list: self.list_stack.len() as u16 }
    }

    fn cur_style(&self, base_size: f32, force_bold: bool) -> TextRunStyle {
        let color = if self.link_url.is_some() {
            COLOR_LINK
        } else if self.quote_depth > 0 {
            COLOR_QUOTE
        } else {
            COLOR_BODY
        };
        TextRunStyle {
            font_family: "Segoe UI",
            size_pt: base_size,
            bold: force_bold || self.bold_depth > 0,
            italic: self.italic_depth > 0,
            underline: self.link_url.is_some(),
            strike: self.strike_depth > 0,
            color,
            bg_color: None,
            y_offset_pt: 0.0,
        }
    }

    fn code_style(&self, base_size: f32) -> TextRunStyle {
        TextRunStyle {
            font_family: "Consolas",
            size_pt: (base_size * (DEFAULT_MONO_PT / DEFAULT_BODY_PT)).max(7.5),
            bold: false,
            italic: false,
            underline: self.link_url.is_some(),
            strike: self.strike_depth > 0,
            color: if self.link_url.is_some() { COLOR_LINK } else { COLOR_CODE_TEXT },
            bg_color: Some(0x00EE_EEF2),
            y_offset_pt: 0.0,
        }
    }

    fn active_base_size(&self) -> f32 {
        if let Some((lvl, _)) = self.heading {
            let idx = (lvl as usize).saturating_sub(1).min(HEADING_SIZES_AT_DEFAULT.len() - 1);
            HEADING_SIZES_AT_DEFAULT[idx] * (self.body_size_pt / DEFAULT_BODY_PT)
        } else {
            self.body_size_pt
        }
    }

    fn push_inline_text(&mut self, text: &str, is_html: bool) {
        if let Some(img) = &mut self.image {
            img.alt.push_str(text);
            return;
        }
        if let Some(buf) = &mut self.code_buf {
            buf.push_str(text);
            return;
        }
        let base_size = self.active_base_size();
        let force_bold = self.heading.is_some();
        let mut style = self.cur_style(base_size, force_bold);
        if is_html && self.link_url.is_none() {
            style.color = COLOR_HTML;
        }
        let inline = if let Some(url) = &self.link_url {
            Inline::Link { text: text.to_string(), url: url.clone(), style }
        } else {
            Inline::Text { text: text.to_string(), style }
        };
        self.push_inline(inline);
    }

    fn push_inline(&mut self, inline: Inline) {
        if let Some((_, ref mut inl)) = self.heading {
            if inl.len() < 512 {
                inl.push(inline);
            }
        } else {
            self.pending_inlines.push(inline);
            // Split monster multi-run paragraphs (e.g. 100k links) to keep DirectWrite linear-time.
            if self.pending_inlines.len() >= 512 && self.table.is_none() {
                self.flush_pending_text();
            }
        }
    }

    fn take_list_marker(&mut self) -> Option<ListMarker> {
        let top = self.list_stack.last_mut()?;
        if !top.first_block_in_item {
            return Some(ListMarker::None);
        }
        top.first_block_in_item = false;
        if let Some(checked) = top.pending_task.take() {
            return Some(ListMarker::Task(checked));
        }
        if top.ordered {
            let n = top.next_num;
            top.next_num = top.next_num.saturating_add(1);
            Some(ListMarker::Number(n))
        } else {
            Some(ListMarker::Bullet)
        }
    }

    fn flush_pending_text(&mut self) {
        if self.pending_inlines.is_empty() {
            return;
        }
        let inlines = std::mem::take(&mut self.pending_inlines);
        let chars = count_inlines_chars(&inlines);
        let indent = self.indent();
        let margin_bot = 7.0 * (self.body_size_pt / DEFAULT_BODY_PT);
        if let Some(marker) = self.take_list_marker() {
            self.blocks.push(Block::ListItem {
                marker,
                inlines,
                indent,
                margin_top_pt: 0.0,
                margin_bottom_pt: 3.5 * (self.body_size_pt / DEFAULT_BODY_PT),
                char_start: self.char_cursor,
            });
        } else {
            self.blocks.push(Block::RichParagraph {
                inlines,
                indent,
                align: crate::dwrite_text::TextHAlign::Left,
                first_line_indent_pt: 0.0,
                margin_top_pt: 0.0,
                margin_bottom_pt: margin_bot,
                page_break_before: false,
                page_break_after: false,
                char_start: self.char_cursor,
            });
        }
        self.char_cursor += chars.saturating_add(1);
    }

    fn handle_event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => self.on_start(tag),
            Event::End(tag) => self.on_end(tag),
            Event::Text(t) => self.push_inline_text(&t, false),
            Event::Code(t) => {
                if let Some(img) = &mut self.image {
                    img.alt.push_str(&t);
                } else {
                    let style = self.code_style(self.active_base_size());
                    let inl = if let Some(url) = &self.link_url {
                        Inline::Link { text: t.into_string(), url: url.clone(), style }
                    } else {
                        Inline::Code { text: t.into_string(), style }
                    };
                    self.push_inline(inl);
                }
            }
            Event::InlineHtml(t) | Event::Html(t) => {
                let s = t.trim_end_matches(&['\r', '\n'][..]);
                if !s.is_empty() {
                    if self.in_paragraph || self.heading.is_some() || self.table.as_ref().is_some_and(|tb| tb.in_cell) {
                        self.push_inline_text(s, true);
                    } else {
                        self.flush_pending_text();
                        let style = TextRunStyle { color: COLOR_HTML, ..TextRunStyle::body(self.body_size_pt) };
                        let chars = s.chars().count() as u32;
                        self.blocks.push(Block::RichParagraph {
                            inlines: vec![Inline::Text { text: s.to_string(), style }],
                            indent: self.indent(),
                            align: crate::dwrite_text::TextHAlign::Left,
                            first_line_indent_pt: 0.0,
                            margin_top_pt: 0.0,
                            margin_bottom_pt: 7.0 * (self.body_size_pt / DEFAULT_BODY_PT),
                            page_break_before: false,
                            page_break_after: false,
                            char_start: self.char_cursor,
                        });
                        self.char_cursor += chars.saturating_add(1);
                    }
                }
            }
            Event::SoftBreak => {
                if self.code_buf.is_some() {
                    if let Some(buf) = &mut self.code_buf {
                        buf.push('\n');
                    }
                } else if self.image.is_some() {
                    if let Some(img) = &mut self.image {
                        img.alt.push(' ');
                    }
                } else {
                    self.push_inline(Inline::SoftBreak);
                }
            }
            Event::HardBreak => {
                if let Some(buf) = &mut self.code_buf {
                    buf.push('\n');
                } else {
                    self.push_inline(Inline::HardBreak);
                }
            }
            Event::Rule => {
                self.flush_pending_text();
                self.blocks.push(Block::Rule { indent: self.indent(), char_start: self.char_cursor });
                self.char_cursor += 2;
            }
            Event::TaskListMarker(checked) => {
                if let Some(top) = self.list_stack.last_mut() {
                    top.pending_task = Some(checked);
                }
            }
            Event::FootnoteReference(t) => self.push_inline_text(&format!("[{t}]"), false),
            Event::InlineMath(t) | Event::DisplayMath(t) => self.push_inline_text(&t, false),
        }
    }

    fn on_start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                self.flush_pending_text();
                self.in_paragraph = true;
            }
            Tag::Heading { level, .. } => {
                self.flush_pending_text();
                let lvl = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.heading = Some((lvl, Vec::new()));
            }
            Tag::BlockQuote(_) => {
                self.flush_pending_text();
                if (self.quote_depth as usize) < crate::safe_alloc::MAX_RECURSION_DEPTH {
                    self.quote_depth += 1;
                } else {
                    self.overflow_quote += 1;
                }
            }
            Tag::CodeBlock(CodeBlockKind::Fenced(_) | CodeBlockKind::Indented) => {
                self.flush_pending_text();
                self.code_buf = Some(String::new());
            }
            Tag::List(start) => {
                self.flush_pending_text();
                if self.list_stack.len() < crate::safe_alloc::MAX_RECURSION_DEPTH {
                    self.list_stack.push(ListState {
                        ordered: start.is_some(),
                        next_num: start.unwrap_or(1),
                        first_block_in_item: false,
                        pending_task: None,
                    });
                } else {
                    self.overflow_list += 1;
                }
            }
            Tag::Item => {
                self.flush_pending_text();
                if self.overflow_list == 0 {
                    if let Some(top) = self.list_stack.last_mut() {
                        top.first_block_in_item = true;
                        top.pending_task = None;
                    }
                }
            }
            Tag::Table(aligns) => {
                self.flush_pending_text();
                self.table = Some(TableBuild {
                    alignments: aligns
                        .into_iter()
                        .map(|a| match a {
                            Alignment::None => TableAlign::None,
                            Alignment::Left => TableAlign::Left,
                            Alignment::Center => TableAlign::Center,
                            Alignment::Right => TableAlign::Right,
                        })
                        .collect(),
                    headers: Vec::new(),
                    rows: Vec::new(),
                    cur_row: Vec::new(),
                    in_head: false,
                    in_cell: false,
                });
            }
            Tag::TableHead => {
                if let Some(tb) = &mut self.table {
                    tb.in_head = true;
                    tb.cur_row.clear();
                }
            }
            Tag::TableRow => {
                if let Some(tb) = &mut self.table {
                    tb.cur_row.clear();
                }
            }
            Tag::TableCell => {
                self.pending_inlines.clear();
                if let Some(tb) = &mut self.table {
                    tb.in_cell = true;
                }
            }
            Tag::Image { dest_url, .. } => {
                self.flush_pending_text();
                self.image = Some(ImageBuild { src: dest_url.into_string(), alt: String::new() });
            }
            Tag::Strong => self.bold_depth = self.bold_depth.saturating_add(1),
            Tag::Emphasis => self.italic_depth = self.italic_depth.saturating_add(1),
            Tag::Strikethrough => self.strike_depth = self.strike_depth.saturating_add(1),
            Tag::Link { dest_url, .. } => self.link_url = Some(dest_url.into_string()),
            _ => {}
        }
    }

    fn on_end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.in_paragraph = false;
                self.flush_pending_text();
            }
            TagEnd::Heading(_) => {
                if let Some((level, inlines)) = self.heading.take() {
                    let plain = inlines_plain_text(&inlines);
                    let id_slug = self.unique_slug(&plain);
                    let chars = count_inlines_chars(&inlines);
                    self.blocks.push(Block::Heading {
                        level,
                        id_slug,
                        inlines,
                        indent: self.indent(),
                        align: crate::dwrite_text::TextHAlign::Left,
                        margin_top_pt: 0.0,
                        margin_bottom_pt: 0.0,
                        page_break_before: false,
                        page_break_after: false,
                        char_start: self.char_cursor,
                    });
                    self.char_cursor += chars.saturating_add(1);
                }
            }
            TagEnd::BlockQuote(_) => {
                self.flush_pending_text();
                if self.overflow_quote > 0 {
                    self.overflow_quote -= 1;
                } else {
                    self.quote_depth = self.quote_depth.saturating_sub(1);
                }
            }
            TagEnd::CodeBlock => {
                if let Some(mut text) = self.code_buf.take() {
                    while text.ends_with('\n') {
                        text.pop();
                    }
                    let chars = text.chars().count() as u32;
                    let _ = self.take_list_marker();
                    self.blocks.push(Block::CodeBlock {
                        text,
                        is_front_matter: false,
                        indent: self.indent(),
                        char_start: self.char_cursor,
                    });
                    self.char_cursor += chars.saturating_add(1);
                }
            }
            TagEnd::List(_) => {
                self.flush_pending_text();
                if self.overflow_list > 0 {
                    self.overflow_list -= 1;
                } else {
                    self.list_stack.pop();
                }
            }
            TagEnd::Item => {
                self.flush_pending_text();
                if let Some(marker) = self.take_list_marker() {
                    if matches!(marker, ListMarker::Task(_)) {
                        self.blocks.push(Block::ListItem {
                            marker,
                            inlines: Vec::new(),
                            indent: self.indent(),
                            margin_top_pt: 0.0,
                            margin_bottom_pt: 3.5 * (self.body_size_pt / DEFAULT_BODY_PT),
                            char_start: self.char_cursor,
                        });
                        self.char_cursor += 1;
                    }
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.pending_inlines);
                if let Some(tb) = &mut self.table {
                    tb.in_cell = false;
                    tb.cur_row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(tb) = &mut self.table {
                    tb.headers = std::mem::take(&mut tb.cur_row);
                    tb.in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(tb) = &mut self.table {
                    tb.rows.push(std::mem::take(&mut tb.cur_row));
                }
            }
            TagEnd::Table => {
                if let Some(mut tb) = self.table.take() {
                    let ncols = tb
                        .alignments
                        .len()
                        .max(tb.headers.len())
                        .max(tb.rows.iter().map(|r| r.len()).max().unwrap_or(0));
                    tb.alignments.resize(ncols, TableAlign::None);
                    tb.headers.resize_with(ncols, Vec::new);
                    for r in &mut tb.rows {
                        r.resize_with(ncols, Vec::new);
                    }
                    let chars = table_char_count(&tb.headers, &tb.rows);
                    self.blocks.push(Block::Table {
                        alignments: tb.alignments,
                        headers: tb.headers,
                        rows: tb.rows,
                        indent: self.indent(),
                        char_start: self.char_cursor,
                    });
                    self.char_cursor += chars.saturating_add(1);
                }
            }
            TagEnd::Image => {
                if let Some(img) = self.image.take() {
                    self.push_image_block(img);
                }
            }
            TagEnd::Strong => self.bold_depth = self.bold_depth.saturating_sub(1),
            TagEnd::Emphasis => self.italic_depth = self.italic_depth.saturating_sub(1),
            TagEnd::Strikethrough => self.strike_depth = self.strike_depth.saturating_sub(1),
            TagEnd::Link => self.link_url = None,
            _ => {}
        }
    }

    fn unique_slug(&mut self, title: &str) -> String {
        let base = github_slug(title);
        let n = self.slug_counts.entry(base.clone()).or_insert(0);
        let slug = if *n == 0 { base } else { format!("{base}-{}", *n) };
        *n += 1;
        slug
    }

    fn push_image_block(&mut self, img: ImageBuild) {
        let indent = self.indent();
        let max_w = (CONTENT_WIDTH_PT - indent.left_pt()).max(120.0);
        let placeholder_w = max_w.min(420.0);
        let placeholder_h = 54.0;
        let trimmed = img.src.trim();
        let lower = trimmed.to_ascii_lowercase();
        let is_remote = lower.starts_with("http://") || lower.starts_with("https://");
        let (resolved_path, width_pt, height_pt, error_note) = if is_remote {
            (None, placeholder_w, placeholder_h, Some("Remote image not loaded".to_string()))
        } else if extract_ascii_scheme(trimmed).is_some() {
            (None, placeholder_w, placeholder_h, Some("Unsupported image path".to_string()))
        } else {
            let clean = simple_percent_decode(trimmed.split(['#', '?']).next().unwrap_or(trimmed));
            let p = Path::new(&clean);
            let candidate = if p.is_absolute() {
                p.to_path_buf()
            } else {
                self.base_dir.map_or_else(|| p.to_path_buf(), |d| d.join(p))
            };
            match image_doc::picture_dimensions(&candidate) {
                Ok((pw, ph)) => {
                    let (mut w_pt, mut h_pt) = image_doc::size_to_points(pw, ph);
                    if w_pt > max_w {
                        let s = max_w / w_pt;
                        w_pt *= s;
                        h_pt *= s;
                    }
                    let max_h = CONTENT_HEIGHT_PT;
                    if h_pt > max_h {
                        let s = max_h / h_pt;
                        w_pt *= s;
                        h_pt *= s;
                    }
                    (Some(candidate), w_pt.max(12.0), h_pt.max(12.0), None)
                }
                Err(_) => (None, placeholder_w, placeholder_h, Some("Image not found".to_string())),
            }
        };
        let label_chars = img.alt.chars().count().max(1) as u32;
        self.blocks.push(Block::Image {
            src: img.src,
            alt: img.alt,
            resolved_path,
            zip_entry: None,
            is_cover_page: false,
            width_pt,
            height_pt,
            error_note,
            indent,
            char_start: self.char_cursor,
        });
        self.char_cursor += label_chars.saturating_add(1);
    }
}

/// Concatenate plain visible text inside an inline slice.
pub fn inlines_plain_text(inlines: &[Inline]) -> String {
    let mut s = String::new();
    for inl in inlines {
        match inl {
            Inline::Text { text, .. } | Inline::Link { text, .. } | Inline::Code { text, .. } => s.push_str(text),
            Inline::SoftBreak => s.push(' '),
            Inline::HardBreak => s.push('\n'),
        }
    }
    s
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

fn table_char_count(headers: &[Vec<Inline>], rows: &[Vec<Vec<Inline>>]) -> u32 {
    let hc: u32 = headers.iter().map(|c| count_inlines_chars(c)).sum();
    let rc: u32 = rows.iter().flat_map(|r| r.iter()).map(|c| count_inlines_chars(c)).sum();
    hc + rc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_slugs_lists_tasks_tables_front_matter_and_images() {
        let md = "---\ntitle: Spec\nauthor: Vish\n---\n# Title\n## Title\n### Title!\n\n\
                  Text with **bold**, *italic*, ~~strike~~, `inline`, [link](https://example.com) and <span>raw</span>.\n\n\
                  - [x] Done task\n- [ ] Todo task\n\n  5. Nested five\n  6. Nested six\n\n\
                  > Quote line\n\n\
                  | Left | Center | Right |\n| :--- | :---: | ---: |\n| A | B | C |\n\n\
                  ---\n\n![Alt text](https://example.com/a.png)\n";
        let parsed = parse_markdown_str(md, None, DEFAULT_BODY_PT);
        assert!(matches!(parsed.blocks[0], Block::CodeBlock { is_front_matter: true, .. }));
        let slugs: Vec<(&str, u8)> = parsed
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Heading { id_slug, level, .. } => Some((id_slug.as_str(), *level)),
                _ => None,
            })
            .collect();
        assert_eq!(slugs, vec![("title", 1), ("title-1", 2), ("title-2", 3)]);

        let has_task_done = parsed
            .blocks
            .iter()
            .any(|b| matches!(b, Block::ListItem { marker: ListMarker::Task(true), .. }));
        let has_num_5 = parsed
            .blocks
            .iter()
            .any(|b| matches!(b, Block::ListItem { marker: ListMarker::Number(5), .. }));
        let has_table = parsed
            .blocks
            .iter()
            .any(|b| matches!(b, Block::Table { alignments, .. } if alignments == &[TableAlign::Left, TableAlign::Center, TableAlign::Right]));
        let has_remote_img = parsed.blocks.iter().any(|b| {
            matches!(
                b,
                Block::Image {
                    alt,
                    error_note: Some(note),
                    ..
                } if alt == "Alt text" && note == "Remote image not loaded"
            )
        });
        let has_rule = parsed.blocks.iter().any(|b| matches!(b, Block::Rule { .. }));
        assert!(has_task_done, "missing task_done in {:?}", parsed.blocks);
        assert!(has_num_5, "missing num_5 in {:?}", parsed.blocks);
        assert!(has_table, "missing table in {:?}", parsed.blocks);
        assert!(has_remote_img, "missing remote_img in {:?}", parsed.blocks);
        assert!(has_rule, "missing rule in {:?}", parsed.blocks);
    }

    #[test]
    fn link_classification_allows_safe_targets_and_blocks_dangerous_ones() {
        let dir = Path::new("docs/sub");
        assert_eq!(
            classify_link("https://example.com/a?x=1", Some(dir)),
            ClassifiedLink::ExternalUrl("https://example.com/a?x=1".into())
        );
        assert_eq!(
            classify_link("mailto:user@example.com", Some(dir)),
            ClassifiedLink::ExternalUrl("mailto:user@example.com".into())
        );
        assert_eq!(
            classify_link("#My-Heading-1", Some(dir)),
            ClassifiedLink::Anchor("my-heading-1".into())
        );
        assert_eq!(
            classify_link("../notes/readme.md#sec", Some(dir)),
            ClassifiedLink::LocalDoc(PathBuf::from("docs/notes/readme.md"))
        );
        assert_eq!(
            classify_link("manual.pdf", Some(dir)),
            ClassifiedLink::LocalDoc(PathBuf::from("docs/sub/manual.pdf"))
        );
        for dangerous in [
            "file:///C:/Windows/win.ini",
            "javascript:alert(1)",
            "data:text/html,hi",
            "tool.exe",
            "run.bat",
            "script.ps1",
            "C:\\Windows\\notepad.exe",
            "//evil.example/share",
            "relative/noext",
        ] {
            assert_eq!(classify_link(dangerous, Some(dir)), ClassifiedLink::Blocked, "must block {dangerous}");
        }
    }
}
