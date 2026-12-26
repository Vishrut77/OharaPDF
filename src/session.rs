//! Startup tab session persistence (`%APPDATA%\pdf_spike\session.txt`).

use std::fs;
use std::path::{Path, PathBuf};

use crate::bookmarks::{escape_field, paths_equal, storage_dir, unescape_field, write_text_atomic};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionData {
    pub active: usize,
    pub paths: Vec<PathBuf>,
}

pub fn session_file_path() -> Option<PathBuf> {
    Some(storage_dir()?.join("session.txt"))
}

pub fn format_session(active: usize, paths: &[PathBuf]) -> String {
    let clamped = if paths.is_empty() { 0 } else { active.min(paths.len() - 1) };
    let mut out = format!("active={clamped}\n");
    for p in paths {
        out.push_str(&escape_field(&p.to_string_lossy()));
        out.push('\n');
    }
    out
}

/// Parse saved session tabs, skipping non-existent files and shifting `active` consistently.
pub fn parse_session_with_exists(text: &str, exists_fn: impl Fn(&Path) -> bool) -> SessionData {
    let mut saved_active: usize = 0;
    let mut raw_paths: Vec<PathBuf> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("active=") {
            saved_active = rest.trim().parse().unwrap_or(0);
            continue;
        }
        raw_paths.push(PathBuf::from(unescape_field(trimmed)));
    }

    let mut kept: Vec<PathBuf> = Vec::new();
    let mut next_active = None;
    for (orig_idx, p) in raw_paths.into_iter().enumerate() {
        if !exists_fn(&p) {
            continue;
        }
        if let Some(dup_idx) = kept.iter().position(|k| paths_equal(k, &p)) {
            if orig_idx == saved_active {
                next_active = Some(dup_idx);
            }
            continue;
        }
        if orig_idx >= saved_active && next_active.is_none() {
            next_active = Some(kept.len());
        }
        kept.push(p);
    }
    let active = if kept.is_empty() {
        0
    } else {
        next_active.unwrap_or(kept.len() - 1).min(kept.len() - 1)
    };
    SessionData { active, paths: kept }
}

pub fn load_session() -> SessionData {
    let Some(file) = session_file_path() else {
        return SessionData { active: 0, paths: Vec::new() };
    };
    let Ok(text) = fs::read_to_string(&file) else {
        return SessionData { active: 0, paths: Vec::new() };
    };
    parse_session_with_exists(&text, |p| p.exists())
}

pub fn save_session(active: usize, paths: &[PathBuf]) -> Result<(), String> {
    let Some(file) = session_file_path() else {
        return Err("APPDATA path is unavailable.".to_string());
    };
    let content = format_session(active, paths);
    if fs::read_to_string(&file).ok().as_deref() == Some(content.as_str()) {
        return Ok(());
    }
    write_text_atomic(&file, &content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_format_skips_missing_and_adjusts_active_tab() {
        let paths = vec![
            PathBuf::from(r"C:\a.pdf"),
            PathBuf::from(r"C:\b.md"),
            PathBuf::from(r"C:\c.epub"),
        ];
        let raw = format_session(2, &paths);
        let parsed = parse_session_with_exists(&raw, |p| !p.to_string_lossy().contains("a.pdf"));
        assert_eq!(parsed.paths, vec![PathBuf::from(r"C:\b.md"), PathBuf::from(r"C:\c.epub")]);
        assert_eq!(parsed.active, 1);

        // If the saved active item itself vanishes, clamp/shift cleanly to the next valid tab.
        let parsed2 = parse_session_with_exists(&raw, |p| p.to_string_lossy().contains("b.md"));
        assert_eq!(parsed2.paths, vec![PathBuf::from(r"C:\b.md")]);
        assert_eq!(parsed2.active, 0);
    }
}
