//! Recent-files list persistence (`%APPDATA%\pdf_spike\recent.txt`) and empty-screen cards.

use std::fs;
use std::path::{Path, PathBuf};

use crate::bookmarks::{self, paths_equal, write_text_atomic};
use crate::tabs::normalize_path;
use crate::toolbar::RectPx;

pub const MAX_RECENT_STORED: usize = 10;
pub const MAX_EMPTY_RECENT: usize = 8;

/// One entry laid out in the empty-screen clickable recent-files list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentCard {
    pub index: usize,
    pub name: String,
    pub folder: String,
    pub full_path: PathBuf,
    pub rect: RectPx,
}

pub fn recent_file_path() -> Option<PathBuf> {
    Some(bookmarks::storage_dir()?.join("recent.txt"))
}

/// Parse UTF-8 lines into newest-first unique recent file paths (at most `MAX_RECENT_STORED`).
pub fn parse_recent_list(text: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::with_capacity(MAX_RECENT_STORED);
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let p = PathBuf::from(trimmed);
        if !out.iter().any(|existing| paths_equal(existing, &p)) {
            out.push(p);
            if out.len() >= MAX_RECENT_STORED {
                break;
            }
        }
    }
    out
}

pub fn format_recent_list(items: &[PathBuf]) -> String {
    let mut out = String::new();
    for p in items.iter().take(MAX_RECENT_STORED) {
        let line = p.to_string_lossy().replace(['\r', '\n'], "");
        if !line.is_empty() {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// Insert `path` at index 0 (newest first), remove any duplicate, and cap at 10. Returns `true` if changed.
pub fn add_recent_path(items: &mut Vec<PathBuf>, path: &Path) -> bool {
    let clean = normalize_path(path);
    if clean.as_os_str().is_empty() {
        return false;
    }
    if items.first().is_some_and(|first| paths_equal(first, &clean)) && items.len() <= MAX_RECENT_STORED {
        return false;
    }
    items.retain(|p| !paths_equal(p, &clean));
    items.insert(0, clean);
    items.truncate(MAX_RECENT_STORED);
    true
}

/// Remove `path` case-insensitively. Returns `true` if the list changed.
pub fn remove_recent_path(items: &mut Vec<PathBuf>, path: &Path) -> bool {
    let prev = items.len();
    items.retain(|p| !paths_equal(p, path));
    items.len() != prev
}

pub fn load_recent() -> Vec<PathBuf> {
    let Some(file) = recent_file_path() else {
        return Vec::new();
    };
    let Ok(text) = fs::read_to_string(&file) else {
        return Vec::new();
    };
    parse_recent_list(&text)
}

pub fn record_recent(path: &Path) -> Result<(), String> {
    let Some(file) = recent_file_path() else {
        return Ok(());
    };
    let existing = fs::read_to_string(&file).unwrap_or_default();
    let mut items = parse_recent_list(&existing);
    if !add_recent_path(&mut items, path) {
        return Ok(());
    }
    write_if_changed(&file, &existing, &format_recent_list(&items))
}

pub fn remove_recent(path: &Path) -> Result<(), String> {
    let Some(file) = recent_file_path() else {
        return Ok(());
    };
    let Ok(existing) = fs::read_to_string(&file) else {
        return Ok(());
    };
    let mut items = parse_recent_list(&existing);
    if !remove_recent_path(&mut items, path) {
        return Ok(());
    }
    write_if_changed(&file, &existing, &format_recent_list(&items))
}

pub fn clear_recent() -> Result<(), String> {
    let Some(file) = recent_file_path() else {
        return Ok(());
    };
    let existing = fs::read_to_string(&file).unwrap_or_default();
    if existing.is_empty() {
        return Ok(());
    }
    write_text_atomic(&file, "")
}

fn write_if_changed(dest: &Path, existing: &str, updated: &str) -> Result<(), String> {
    if existing == updated {
        return Ok(());
    }
    write_text_atomic(dest, updated)
}

/// Split a path into display filename and parent folder string.
pub fn display_name_and_folder(path: &Path) -> (String, String) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string());
    let folder = path
        .parent()
        .map(|p| strip_verbatim(&p.to_string_lossy()))
        .unwrap_or_default();
    (name, folder)
}

fn strip_verbatim(s: &str) -> String {
    s.strip_prefix(r"\\?\").unwrap_or(s).to_string()
}

/// Compute centered vertical geometry for the empty screen hint + clickable recent list.
pub fn compute_empty_layout(
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    scale: f64,
    recent: &[PathBuf],
) -> (RectPx, RectPx, Vec<RecentCard>) {
    let count = recent.len().min(MAX_EMPTY_RECENT);
    let box_w = doc_w.saturating_sub((32.0 * scale) as u32).min((440.0 * scale).round() as u32).max(120);
    let bx = doc_x + doc_w.saturating_sub(box_w) / 2;
    let hint_h = (28.0 * scale).ceil().max(24.0) as u32;
    if count == 0 {
        let hy = full_pdf_h.saturating_sub(hint_h) / 2;
        return (RectPx { x: bx, y: hy, w: box_w, h: hint_h }, RectPx { x: bx, y: hy, w: 0, h: 0 }, Vec::new());
    }
    let gap = (12.0 * scale).round() as u32;
    let hdr_h = (22.0 * scale).round() as u32;
    let row_h = (28.0 * scale).round().max(22.0) as u32;
    let row_gap = (2.0 * scale).round() as u32;
    let list_h = count as u32 * row_h + (count as u32).saturating_sub(1) * row_gap;
    let total_h = hint_h + gap + hdr_h + (4.0 * scale).round() as u32 + list_h;
    let top_y = full_pdf_h.saturating_sub(total_h) / 2;
    let top_y = top_y.max((12.0 * scale).round() as u32);
    let hint_r = RectPx { x: bx, y: top_y, w: box_w, h: hint_h };
    let hdr_r = RectPx { x: bx, y: top_y + hint_h + gap, w: box_w, h: hdr_h };

    let mut cy = hdr_r.y + hdr_r.h + (4.0 * scale).round() as u32;
    let mut cards = Vec::with_capacity(count);
    for (idx, p) in recent.iter().take(count).enumerate() {
        let (name, folder) = display_name_and_folder(p);
        cards.push(RecentCard {
            index: idx,
            name,
            folder,
            full_path: p.clone(),
            rect: RectPx { x: bx, y: cy, w: box_w, h: row_h },
        });
        cy += row_h + row_gap;
    }
    (hint_r, hdr_r, cards)
}

pub fn hit_test_cards(cards: &[RecentCard], x: f64, pdf_y: f64) -> Option<usize> {
    cards.iter().find(|c| c.rect.contains(x, pdf_y)).map(|c| c.index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_list_dedupes_newest_first_and_caps_ten() {
        let mut list = Vec::new();
        for i in 0..12 {
            let p = PathBuf::from(format!(r"C:\docs\file_{i}.pdf"));
            assert!(add_recent_path(&mut list, &p));
        }
        assert_eq!(list.len(), 10);
        assert_eq!(list[0], PathBuf::from(r"C:\docs\file_11.pdf"));
        assert_eq!(list[9], PathBuf::from(r"C:\docs\file_2.pdf"));

        // Re-adding newest is a no-op (no unnecessary disk write).
        assert!(!add_recent_path(&mut list, Path::new(r"c:\DOCS\FILE_11.PDF")));
        // Re-adding older item promotes it to top without duplicate.
        assert!(add_recent_path(&mut list, Path::new(r"c:\docs\file_5.pdf")));
        assert_eq!(list.len(), 10);
        assert_eq!(list[0], PathBuf::from(r"c:\docs\file_5.pdf"));
        assert_eq!(list.iter().filter(|p| p.to_string_lossy().to_ascii_lowercase().contains("file_5")).count(), 1);

        let raw = format_recent_list(&list);
        assert_eq!(parse_recent_list(&raw).len(), 10);
        assert!(remove_recent_path(&mut list, Path::new(r"C:\docs\FILE_5.pdf")));
        assert_eq!(list.len(), 9);
    }

    #[test]
    fn empty_layout_shows_up_to_eight_non_overlapping_cards() {
        let paths: Vec<PathBuf> = (0..10).map(|i| PathBuf::from(format!(r"C:\folder\book_{i}.pdf"))).collect();
        let (hint, hdr, cards) = compute_empty_layout(0, 900, 620, 1.0, &paths);
        assert_eq!(cards.len(), 8);
        assert!(hint.y + hint.h < hdr.y);
        assert!(hdr.y + hdr.h < cards[0].rect.y);
        for w in cards.windows(2) {
            assert!(w[0].rect.y + w[0].rect.h <= w[1].rect.y);
        }
        let target = &cards[3].rect;
        assert_eq!(hit_test_cards(&cards, target.x as f64 + 5.0, target.y as f64 + 5.0), Some(3));
        assert_eq!(hit_test_cards(&cards, 1.0, 1.0), None);
    }
}
