use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::document::{Document, PageText};
use crate::menu;
use crate::outline::collapse_spaces;
use crate::tabs::normalize_path;

/// One saved page bookmark inside a document.
#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub page: usize,
    pub offset_pt: f32,
    pub heading: String,
    pub chapter: Option<u16>,
    pub char_offset: Option<u32>,
}

impl Bookmark {
    pub fn display_title(&self) -> String {
        format_display_title(&self.heading, self.page)
    }
}

/// One saved favourite page across any document.
#[derive(Clone, Debug, PartialEq)]
pub struct Favourite {
    pub path: PathBuf,
    pub page: usize,
    pub offset_pt: f32,
    pub heading: String,
    pub chapter: Option<u16>,
    pub char_offset: Option<u32>,
}

impl Favourite {
    pub fn display_title(&self) -> String {
        format_display_title(&self.heading, self.page)
    }
}

/// One line of extracted text used for automatic page heading detection.
#[derive(Clone, Debug, PartialEq)]
pub struct PageLine {
    pub text: String,
    pub height: f32,
    pub y_top: f32,
}

pub fn format_display_title(heading: &str, page: usize) -> String {
    let clean = collapse_spaces(heading);
    if clean.is_empty() {
        format!("Page {}", page + 1)
    } else {
        format!("{clean} - Page {}", page + 1)
    }
}

pub(crate) fn storage_dir() -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("OharaPDF"))
}

pub fn bookmarks_file_path() -> Option<PathBuf> {
    Some(storage_dir()?.join("bookmarks.txt"))
}

pub fn favourites_file_path() -> Option<PathBuf> {
    Some(storage_dir()?.join("favourites.txt"))
}

/// Compare two filesystem paths using canonicalized form and Windows case-insensitivity.
pub fn paths_equal(a: &Path, b: &Path) -> bool {
    let na = normalize_path(a);
    let nb = normalize_path(b);
    if na == nb {
        return true;
    }
    #[cfg(windows)]
    {
        let sa = strip_win_prefix(&na.to_string_lossy());
        let sb = strip_win_prefix(&nb.to_string_lossy());
        return sa.eq_ignore_ascii_case(&sb);
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn strip_win_prefix(s: &str) -> String {
    s.strip_prefix(r"\\?\").unwrap_or(s).to_string()
}

/// Read only bookmarks belonging to `doc_path` from `%APPDATA%\pdf_spike\bookmarks.txt`.
pub fn load_bookmarks_for_doc(doc_path: &Path) -> Vec<Bookmark> {
    let Some(file) = bookmarks_file_path() else {
        return Vec::new();
    };
    let Ok(text) = fs::read_to_string(&file) else {
        return Vec::new();
    };
    let mut items = parse_bookmarks_for_doc(&text, doc_path);
    sort_bookmarks(&mut items);
    items
}

/// Update `%APPDATA%\pdf_spike\bookmarks.txt` with `doc_items` for `doc_path`, preserving other docs.
pub fn save_bookmarks_for_doc(doc_path: &Path, doc_items: &[Bookmark]) -> Result<(), String> {
    let Some(file) = bookmarks_file_path() else {
        return Err("APPDATA path is unavailable.".to_string());
    };
    let existing = fs::read_to_string(&file).unwrap_or_default();
    let target = normalize_path(doc_path);
    let out = merge_bookmarks_text(&existing, &target, doc_items);
    write_text_atomic(&file, &out)
}

/// Return whether any saved favourite points to `doc_path`.
pub fn has_favourite_for_doc(doc_path: &Path) -> bool {
    load_favourites().iter().any(|f| paths_equal(&f.path, doc_path))
}

/// Read all saved favourites from `%APPDATA%\pdf_spike\favourites.txt`.
pub fn load_favourites() -> Vec<Favourite> {
    let Some(file) = favourites_file_path() else {
        return Vec::new();
    };
    let Ok(text) = fs::read_to_string(&file) else {
        return Vec::new();
    };
    parse_favourites(&text)
}

/// Save all favourites atomically to `%APPDATA%\pdf_spike\favourites.txt`.
pub fn save_favourites(items: &[Favourite]) -> Result<(), String> {
    let Some(file) = favourites_file_path() else {
        return Err("APPDATA path is unavailable.".to_string());
    };
    let out = format_favourites(items);
    write_text_atomic(&file, &out)
}

/// Toggle bookmark on `page`: removes if any exist on `page`, otherwise inserts and sorts.
#[cfg(test)]
pub fn toggle_bookmark(
    list: &mut Vec<Bookmark>,
    page: usize,
    offset_pt: f32,
    heading_fn: impl FnOnce() -> String,
) -> bool {
    toggle_bookmark_with_offset(list, page, offset_pt, None, heading_fn)
}

/// Toggle bookmark on `page` with an optional `(chapter, char_offset)` position for flowing docs/EPUBs.
pub fn toggle_bookmark_with_offset(
    list: &mut Vec<Bookmark>,
    page: usize,
    offset_pt: f32,
    pos: Option<(Option<u16>, u32)>,
    heading_fn: impl FnOnce() -> String,
) -> bool {
    if list.iter().any(|b| b.page == page) {
        list.retain(|b| b.page != page);
        return false;
    }
    let (chapter, char_offset) = match pos {
        Some((ch, off)) => (ch, Some(off)),
        None => (None, None),
    };
    list.push(Bookmark {
        page,
        offset_pt: offset_pt.max(0.0),
        heading: heading_fn(),
        chapter,
        char_offset,
    });
    sort_bookmarks(list);
    true
}

/// Toggle favourite on `(doc_path, page)`: removes if present, otherwise appends a new favourite.
#[cfg(test)]
pub fn toggle_favourite(
    list: &mut Vec<Favourite>,
    doc_path: &Path,
    page: usize,
    offset_pt: f32,
    heading_fn: impl FnOnce() -> String,
) -> bool {
    toggle_favourite_with_offset(list, doc_path, page, offset_pt, None, heading_fn)
}

/// Toggle favourite on `(doc_path, page)` with an optional `(chapter, char_offset)` position.
pub fn toggle_favourite_with_offset(
    list: &mut Vec<Favourite>,
    doc_path: &Path,
    page: usize,
    offset_pt: f32,
    pos: Option<(Option<u16>, u32)>,
    heading_fn: impl FnOnce() -> String,
) -> bool {
    if let Some(idx) = list.iter().position(|f| paths_equal(&f.path, doc_path) && f.page == page) {
        list.remove(idx);
        return false;
    }
    let (chapter, char_offset) = match pos {
        Some((ch, off)) => (ch, Some(off)),
        None => (None, None),
    };
    list.push(Favourite {
        path: normalize_path(doc_path),
        page,
        offset_pt: offset_pt.max(0.0),
        heading: heading_fn(),
        chapter,
        char_offset,
    });
    true
}

/// Re-map any flowing-document or EPUB bookmarks whose `char_offset` is set after re-pagination.
pub fn remap_bookmarks_for_doc(list: &mut [Bookmark], doc: &dyn Document) {
    for b in list.iter_mut() {
        if let Some(ch_off) = b.char_offset {
            if let Some((pg, off)) = doc.page_for_pos(b.chapter.unwrap_or(0), ch_off) {
                b.page = pg;
                b.offset_pt = off;
            }
        }
    }
    sort_bookmarks(list);
}

/// Re-map any flowing-document or EPUB favourites for `doc_path` whose `char_offset` is set.
pub fn remap_favourites_for_doc(list: &mut [Favourite], doc_path: &Path, doc: &dyn Document) {
    for f in list.iter_mut() {
        if paths_equal(&f.path, doc_path) {
            if let Some(ch_off) = f.char_offset {
                if let Some((pg, off)) = doc.page_for_pos(f.chapter.unwrap_or(0), ch_off) {
                    f.page = pg;
                    f.offset_pt = off;
                }
            }
        }
    }
}

/// Choose a bookmark/favourite heading using outline first, then on-demand page text (freed immediately).
pub fn choose_doc_page_heading(doc: &dyn Document, page: usize, unrotated_page_h: f32) -> String {
    if let Some(title) = doc.outline_heading_for_page(page) {
        return title;
    }
    let Ok(pt) = doc.page_text(page) else {
        return String::new();
    };
    let lines = page_lines_from_page_text(&pt);
    drop(pt);
    heading_from_lines(&lines, unrotated_page_h).unwrap_or_default()
}

/// Group `PageText` characters by line into pure `PageLine` descriptors.
pub fn page_lines_from_page_text(pt: &PageText) -> Vec<PageLine> {
    let mut out: Vec<PageLine> = Vec::new();
    let mut cur_line: Option<usize> = None;
    let mut text = String::new();
    let mut sum_h = 0.0f32;
    let mut count = 0u32;
    let mut min_y = f32::MAX;

    for ch in &pt.chars {
        if ch.ch == '\n' {
            continue;
        }
        if cur_line != Some(ch.line) {
            push_line(&mut out, &mut text, sum_h, count, min_y);
            cur_line = Some(ch.line);
            sum_h = 0.0;
            count = 0;
            min_y = f32::MAX;
        }
        text.push(ch.ch);
        sum_h += ch.box_pts.height;
        count += 1;
        min_y = min_y.min(ch.box_pts.y);
    }
    push_line(&mut out, &mut text, sum_h, count, min_y);
    out.sort_by(|a, b| a.y_top.total_cmp(&b.y_top));
    out
}

fn push_line(out: &mut Vec<PageLine>, text: &mut String, sum_h: f32, count: u32, min_y: f32) {
    if count > 0 {
        let clean = collapse_spaces(text);
        if !clean.is_empty() {
            out.push(PageLine {
                text: clean,
                height: sum_h / count as f32,
                y_top: min_y,
            });
        }
    }
    text.clear();
}

/// Pure heading selection from extracted lines: returns `None` when nothing qualifies.
pub fn heading_from_lines(lines: &[PageLine], page_height: f32) -> Option<String> {
    if lines.is_empty() || page_height <= 0.0 {
        return None;
    }
    let cleaned: Vec<PageLine> = lines
        .iter()
        .map(|l| PageLine {
            text: collapse_spaces(&l.text),
            height: l.height,
            y_top: l.y_top,
        })
        .collect();

    let largest_h = cleaned
        .iter()
        .filter(|l| is_valid_candidate(&l.text))
        .map(|l| l.height)
        .fold(0.0f32, f32::max);
    if largest_h <= 0.0 {
        return None;
    }

    let best_idx = pick_best_heading_line(&cleaned, page_height, largest_h)?;
    let best = &cleaned[best_idx];
    let joined = match cleaned.get(best_idx + 1) {
        Some(next) if can_join_next(best, next, page_height, largest_h) => {
            format!("{} {}", best.text, next.text)
        }
        _ => best.text.clone(),
    };
    Some(truncate_heading(&collapse_spaces(&joined), 60))
}

/// Pure heading helper that falls back to `"Page N"` when no heading is found.
#[cfg(test)]
pub fn choose_heading_or_fallback(lines: &[PageLine], page_height: f32, page_1based: usize) -> String {
    heading_from_lines(lines, page_height).unwrap_or_else(|| format!("Page {page_1based}"))
}

fn is_valid_candidate(text: &str) -> bool {
    text.chars().count() >= 3
        && !text.chars().all(|c| c.is_ascii_digit() || c.is_whitespace())
        && text.chars().any(|c| c.is_alphanumeric())
}

fn in_ignored_margin(l: &PageLine, page_height: f32, largest_h: f32) -> bool {
    let top_band = page_height * 0.05;
    let bot_band = page_height * 0.92;
    (l.y_top < top_band || (l.y_top + l.height) > bot_band) && l.height < largest_h * 0.98
}

fn pick_best_heading_line(lines: &[PageLine], page_height: f32, largest_h: f32) -> Option<usize> {
    let half_h = page_height * 0.5;
    let mut best: Option<(usize, f32, f32)> = None;
    for (idx, l) in lines.iter().enumerate() {
        let y_mid = l.y_top + l.height * 0.5;
        if y_mid > half_h || !is_valid_candidate(&l.text) || in_ignored_margin(l, page_height, largest_h) {
            continue;
        }
        let better = match best {
            None => true,
            Some((_, bh, by)) => l.height > bh + 0.05 || ((l.height - bh).abs() <= 0.05 && l.y_top < by),
        };
        if better {
            best = Some((idx, l.height, l.y_top));
        }
    }
    best.map(|(idx, _, _)| idx)
}

fn can_join_next(first: &PageLine, next: &PageLine, page_height: f32, largest_h: f32) -> bool {
    if !next.text.chars().any(|c| c.is_alphanumeric())
        || next.text.chars().all(|c| c.is_ascii_digit() || c.is_whitespace())
        || in_ignored_margin(next, page_height, largest_h)
    {
        return false;
    }
    let same_height = (next.height - first.height).abs() <= first.height * 0.15;
    let gap = next.y_top - (first.y_top + first.height);
    same_height && gap >= -first.height * 0.4 && gap < first.height * 1.5
}

fn truncate_heading(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let prefix: String = text.chars().take(keep).collect();
    format!("{}...", prefix.trim_end())
}

pub fn sort_bookmarks(list: &mut [Bookmark]) {
    list.sort_by(|a, b| a.page.cmp(&b.page).then_with(|| a.offset_pt.total_cmp(&b.offset_pt)));
}

pub fn parse_bookmarks_for_doc(text: &str, doc_path: &Path) -> Vec<Bookmark> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((path_str, page, offset_pt, heading, chapter, char_offset)) = parse_record_line(line) else {
            continue;
        };
        if paths_equal(Path::new(&path_str), doc_path) {
            out.push(Bookmark { page, offset_pt, heading, chapter, char_offset });
        }
    }
    sort_bookmarks(&mut out);
    out
}

pub fn merge_bookmarks_text(existing: &str, normalized_doc: &Path, doc_items: &[Bookmark]) -> String {
    let mut out = String::new();
    for line in existing.lines() {
        if let Some((path_str, _, _, _, _, _)) = parse_record_line(line) {
            if paths_equal(Path::new(&path_str), normalized_doc) {
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    let doc_str = normalized_doc.to_string_lossy();
    let mut sorted = doc_items.to_vec();
    sort_bookmarks(&mut sorted);
    for b in sorted {
        push_record_line(&mut out, &doc_str, b.page, b.offset_pt, &b.heading, b.chapter, b.char_offset);
    }
    out
}

pub fn parse_favourites(text: &str) -> Vec<Favourite> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((path_str, page, offset_pt, heading, chapter, char_offset)) = parse_record_line(line) else {
            continue;
        };
        out.push(Favourite {
            path: PathBuf::from(path_str),
            page,
            offset_pt,
            heading,
            chapter,
            char_offset,
        });
    }
    out
}

pub fn format_favourites(items: &[Favourite]) -> String {
    let mut out = String::new();
    for f in items {
        let path_str = f.path.to_string_lossy();
        push_record_line(&mut out, &path_str, f.page, f.offset_pt, &f.heading, f.chapter, f.char_offset);
    }
    out
}

fn parse_record_line(line: &str) -> Option<(String, usize, f32, String, Option<u16>, Option<u32>)> {
    let mut parts = line.splitn(4, '\t');
    let raw_path = parts.next()?;
    let page: usize = parts.next()?.trim().parse().ok()?;
    let offset_pt: f32 = parts.next()?.trim().parse().ok()?;
    let rest = parts.next()?;
    if raw_path.is_empty() || !offset_pt.is_finite() {
        return None;
    }
    let (raw_name, chapter, char_offset) = match rest.rsplit_once('\t') {
        Some((name, tail)) => match parse_at_pos(tail.trim()) {
            Some((ch, off)) => (name, ch, Some(off)),
            None => (rest, None, None),
        },
        None => (rest, None, None),
    };
    let decoded = unescape_field(raw_name);
    let heading = if decoded == format!("Page {}", page + 1) {
        String::new()
    } else {
        decoded
    };
    Some((unescape_field(raw_path), page, offset_pt.max(0.0), heading, chapter, char_offset))
}

fn parse_at_pos(tail: &str) -> Option<(Option<u16>, u32)> {
    let s = tail.strip_prefix('@')?;
    if let Some((ch_s, off_s)) = s.split_once(':') {
        let ch = ch_s.parse::<u16>().ok()?;
        let off = off_s.parse::<u32>().ok()?;
        Some((Some(ch), off))
    } else {
        let off = s.parse::<u32>().ok()?;
        Some((None, off))
    }
}

fn push_record_line(
    out: &mut String,
    path_str: &str,
    page: usize,
    offset_pt: f32,
    heading: &str,
    chapter: Option<u16>,
    char_offset: Option<u32>,
) {
    out.push_str(&escape_field(path_str));
    out.push('\t');
    out.push_str(&page.to_string());
    out.push('\t');
    out.push_str(&format!("{:.2}", offset_pt.max(0.0)));
    out.push('\t');
    out.push_str(&escape_field(heading));
    match (chapter, char_offset) {
        (Some(ch), Some(off)) => out.push_str(&format!("\t@{ch}:{off}")),
        (None, Some(off)) => out.push_str(&format!("\t@{off}")),
        _ => {}
    }
    out.push('\n');
}

pub(crate) fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn unescape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn write_text_atomic(dest: &Path, content: &str) -> Result<(), String> {
    let Some(parent) = dest.parent() else {
        return Err("Invalid storage path.".to_string());
    };
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create folder: {e}"))?;
    let pid = std::process::id();
    let tmp = parent.join(format!(
        "{}.{}.tmp",
        dest.file_name().and_then(|n| n.to_str()).unwrap_or("data"),
        pid
    ));
    fs::write(&tmp, content.as_bytes()).map_err(|e| format!("Failed writing temp file: {e}"))?;
    if let Err(err) = menu::replace_file_atomic(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hayro_backend::HayroDocument;

    #[test]
    fn bookmarks_roundtrip_sorts_preserves_unicode_and_legacy_page_n() {
        let doc_a = Path::new("C:\\Docs\\हिन्दी_દસ્તાવેજ.pdf");
        let doc_b = Path::new("C:\\Docs\\other.pdf");
        let existing = merge_bookmarks_text(
            "",
            doc_b,
            &[Bookmark { page: 2, offset_pt: 40.0, heading: "Keep me".to_string(), chapter: None, char_offset: None }],
        );
        let mut list_a = Vec::new();
        assert!(toggle_bookmark(&mut list_a, 5, 120.5, String::new));
        assert!(toggle_bookmark(&mut list_a, 1, 12.0, || "Intro".to_string()));
        assert!(toggle_bookmark_with_offset(&mut list_a, 3, 44.0, Some((Some(4), 9876)), || "TextPos".to_string()));
        assert_eq!(list_a[0].page, 1);
        assert_eq!(list_a[0].display_title(), "Intro - Page 2");
        assert_eq!(list_a[1].chapter, Some(4));
        assert_eq!(list_a[1].char_offset, Some(9876));
        assert_eq!(list_a[2].display_title(), "Page 6");

        let merged = merge_bookmarks_text(&existing, doc_a, &list_a);
        assert!(merged.contains("@4:9876"));
        let legacy_mixed = format!("{merged}C:\\Docs\\हिन्दी_દસ્તાવેજ.pdf\t9\t0.00\tPage 10\t@450\n");
        let parsed_a = parse_bookmarks_for_doc(&legacy_mixed, doc_a);
        let parsed_b = parse_bookmarks_for_doc(&legacy_mixed, doc_b);
        assert_eq!(parsed_a.len(), 4);
        assert_eq!(parsed_a[1].chapter, Some(4));
        assert_eq!(parsed_a[1].char_offset, Some(9876));
        assert_eq!(parsed_a[3].chapter, None);
        assert_eq!(parsed_a[3].char_offset, Some(450));
        assert_eq!(parsed_a[3].display_title(), "Page 10");
        assert_eq!(parsed_b.len(), 1);
        assert_eq!(parsed_b[0].heading, "Keep me");

        assert!(!toggle_bookmark(&mut list_a, 1, 0.0, String::new));
        assert_eq!(list_a.len(), 2);
    }

    #[test]
    fn favourites_roundtrip_handles_tabs_and_hindi_gujarati_paths() {
        let path = Path::new("D:\\फ़ाइल\\ગુજરાતી_report.pdf");
        let mut favs = Vec::new();
        assert!(toggle_favourite(&mut favs, path, 3, 25.5, || "Overview".to_string()));
        assert_eq!(favs[0].display_title(), "Overview - Page 4");
        favs[0].heading = "Important\tNote".to_string();

        let txt = format_favourites(&favs);
        let back = parse_favourites(&txt);
        assert_eq!(back, favs);

        assert!(!toggle_favourite(&mut favs, path, 3, 0.0, String::new));
        assert!(favs.is_empty());
    }

    #[test]
    fn pure_heading_picker_handles_size_margins_digits_join_truncate_and_fallback() {
        let page_h = 800.0;
        let lines = vec![
            PageLine { text: "Running Header".into(), height: 10.0, y_top: 15.0 },
            PageLine { text: "12345".into(), height: 24.0, y_top: 80.0 },
            PageLine { text: "---".into(), height: 24.0, y_top: 100.0 },
            PageLine { text: "HI".into(), height: 26.0, y_top: 110.0 },
            PageLine { text: "Chapter 2:".into(), height: 20.0, y_top: 140.0 },
            PageLine { text: "System Architecture".into(), height: 20.0, y_top: 170.0 },
            PageLine { text: "Body paragraph text here".into(), height: 12.0, y_top: 220.0 },
            PageLine { text: "Footer Note".into(), height: 10.0, y_top: 760.0 },
        ];
        assert_eq!(choose_heading_or_fallback(&lines, page_h, 5), "Chapter 2: System Architecture");

        // Gap >= 1.5 * height is NOT joined
        let separated = vec![
            PageLine { text: "Title One".into(), height: 20.0, y_top: 100.0 },
            PageLine { text: "Title Two".into(), height: 20.0, y_top: 160.0 },
        ];
        assert_eq!(choose_heading_or_fallback(&separated, page_h, 3), "Title One");

        // Long text cut to 60 characters with ellipsis
        let long = vec![PageLine {
            text: "A Very Long Heading That Definitely Exceeds Sixty Characters Total Here".into(),
            height: 22.0,
            y_top: 90.0,
        }];
        let cut = choose_heading_or_fallback(&long, page_h, 2);
        assert!(cut.chars().count() <= 60 && cut.ends_with("..."));

        // Empty or lower-half only falls back to "Page N"
        assert_eq!(choose_heading_or_fallback(&[], page_h, 7), "Page 7");
        let lower_only = vec![PageLine { text: "Bottom Only".into(), height: 18.0, y_top: 500.0 }];
        assert_eq!(choose_heading_or_fallback(&lower_only, page_h, 7), "Page 7");
    }

    #[test]
    fn heading_choice_on_real_report_and_scanned_pdfs() {
        let report_path = Path::new("Main Final Report.pdf");
        if report_path.exists() {
            let doc = HayroDocument::open(report_path).expect("open Main Final Report.pdf");
            let samples = [0usize, 1, 2, 3, 5, 7, 10, 15, 20, 30];
            for p in samples {
                if p < doc.page_count() {
                    let (_, h) = doc.page_size(p, 0);
                    let heading = choose_doc_page_heading(&doc, p, h);
                    let disp = format_display_title(&heading, p);
                    println!("REPORT_PAGE_{}={disp}", p + 1);
                    assert!(!disp.is_empty());
                }
            }
            // Cover page (page 0) has text -> non-empty heading
            let (_, h0) = doc.page_size(0, 0);
            assert!(!choose_doc_page_heading(&doc, 0, h0).is_empty());
        }
        let scanned_path = Path::new("scanned.pdf");
        if scanned_path.exists() {
            let sdoc = HayroDocument::open(scanned_path).expect("open scanned.pdf");
            let (_, hs) = sdoc.page_size(0, 0);
            let h = choose_doc_page_heading(&sdoc, 0, hs);
            assert_eq!(format_display_title(&h, 0), "Page 1");
        }
    }
}
