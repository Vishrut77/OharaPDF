//! Remembered per-file reading positions (`%APPDATA%\pdf_spike\lastpos.txt`) and global UI prefs (`prefs.txt`).

use std::fs;
use std::path::{Path, PathBuf};

use crate::bookmarks::{escape_field, paths_equal, storage_dir, unescape_field, write_text_atomic};
use crate::flow_layout::TextViewSettings;
use crate::search_web::SearchEngine;
use crate::tabs::normalize_path;

pub const MAX_LASTPOS_ENTRIES: usize = 300;
pub const MIN_SENSITIVITY: f32 = 0.25;
pub const MAX_SENSITIVITY: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadingMode {
    Normal,
    Dark,
    Sepia,
}

impl ReadingMode {
    pub fn next(self) -> Self {
        match self {
            Self::Normal => Self::Dark,
            Self::Dark => Self::Sepia,
            Self::Sepia => Self::Normal,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Dark => "dark",
            Self::Sepia => "sepia",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "sepia" => Self::Sepia,
            _ => Self::Normal,
        }
    }
}

/// Global viewer preferences saved in `%APPDATA%\pdf_spike\prefs.txt`.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub remember_position: bool,
    pub reopen_session: bool,
    pub zoom_wheel_speed: f32,
    pub zoom_pinch_speed: f32,
    pub scroll_wheel_speed: f32,
    pub scroll_touchpad_speed: f32,
    pub search_engine: SearchEngine,
    pub custom_search_url: String,
    pub reading_mode: ReadingMode,
    pub asked_default_reader: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            remember_position: true,
            reopen_session: false,
            zoom_wheel_speed: 1.0,
            zoom_pinch_speed: 1.0,
            scroll_wheel_speed: 1.0,
            scroll_touchpad_speed: 1.0,
            search_engine: SearchEngine::Google,
            custom_search_url: String::new(),
            reading_mode: ReadingMode::Normal,
            asked_default_reader: false,
        }
    }
}

/// Complete remembered state for one document in `lastpos.txt`.
#[derive(Clone, Debug, PartialEq)]
pub struct LastPosEntry {
    pub path: PathBuf,
    pub chapter: u16,
    pub char_offset: Option<u32>,
    pub page: usize,
    pub zoom_percent: u32,
    pub rotation: u16,
    pub continuous: bool,
    pub book_view: bool,
    pub cover_alone: bool,
    pub scroll_x: i64,
    pub scroll_y: i64,
    pub text_settings: Option<TextViewSettings>,
    /// `false` for legacy 3-column EPUB lines that only stored `(chapter, char_offset)`.
    pub has_layout_prefs: bool,
}

pub fn prefs_file_path() -> Option<PathBuf> {
    Some(storage_dir()?.join("prefs.txt"))
}

pub fn lastpos_file_path() -> Option<PathBuf> {
    Some(storage_dir()?.join("lastpos.txt"))
}

pub fn parse_prefs(text: &str) -> Prefs {
    let mut p = Prefs::default();
    let parse_spd = |v: &str| v.trim().parse::<f32>().ok().filter(|x| x.is_finite()).map(|x| x.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY));
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((k, v)) = trimmed.split_once('=') else { continue };
        let val = matches!(v.trim(), "1" | "true" | "yes" | "on");
        match k.trim() {
            "remember_position" => p.remember_position = val,
            "reopen_session" => p.reopen_session = val,
            "zoom_wheel_speed" => if let Some(s) = parse_spd(v) { p.zoom_wheel_speed = s; },
            "zoom_pinch_speed" => if let Some(s) = parse_spd(v) { p.zoom_pinch_speed = s; },
            "scroll_wheel_speed" => if let Some(s) = parse_spd(v) { p.scroll_wheel_speed = s; },
            "scroll_touchpad_speed" => if let Some(s) = parse_spd(v) { p.scroll_touchpad_speed = s; },
            "search_engine" => p.search_engine = SearchEngine::from_id(v.trim()),
            "custom_search_url" => p.custom_search_url = v.trim().to_string(),
            "reading_mode" => p.reading_mode = ReadingMode::from_str(v),
            "asked_default_reader" => p.asked_default_reader = val,
            _ => {}
        }
    }
    p
}

pub fn format_prefs(p: &Prefs) -> String {
    format!(
        "remember_position={}\nreopen_session={}\nzoom_wheel_speed={:.3}\nzoom_pinch_speed={:.3}\nscroll_wheel_speed={:.3}\nscroll_touchpad_speed={:.3}\nsearch_engine={}\ncustom_search_url={}\nreading_mode={}\nasked_default_reader={}\n",
        if p.remember_position { 1 } else { 0 },
        if p.reopen_session { 1 } else { 0 },
        p.zoom_wheel_speed.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY),
        p.zoom_pinch_speed.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY),
        p.scroll_wheel_speed.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY),
        p.scroll_touchpad_speed.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY),
        p.search_engine.id(),
        p.custom_search_url.trim().replace(['\r', '\n'], ""),
        p.reading_mode.as_str(),
        if p.asked_default_reader { 1 } else { 0 }
    )
}

pub fn load_prefs() -> Prefs {
    let Some(file) = prefs_file_path() else { return Prefs::default() };
    fs::read_to_string(&file).map_or_else(|_| Prefs::default(), |t| parse_prefs(&t))
}

pub fn save_prefs(p: &Prefs) -> Result<(), String> {
    let Some(file) = prefs_file_path() else {
        return Err("APPDATA path is unavailable.".to_string());
    };
    let next = format_prefs(p);
    if fs::read_to_string(&file).ok().as_deref() == Some(next.as_str()) {
        return Ok(());
    }
    write_text_atomic(&file, &next)
}

pub fn parse_lastpos_line(line: &str) -> Option<LastPosEntry> {
    let fields: Vec<&str> = line.split('\t').collect();
    if fields.len() == 3 {
        let path = PathBuf::from(unescape_field(fields[0]));
        let ch: u16 = fields[1].trim().parse().ok()?;
        let off: u32 = fields[2].trim().parse().ok()?;
        if path.as_os_str().is_empty() {
            return None;
        }
        return Some(LastPosEntry {
            path,
            chapter: ch,
            char_offset: Some(off),
            page: 0,
            zoom_percent: 100,
            rotation: 0,
            continuous: true,
            book_view: false,
            cover_alone: true,
            scroll_x: 0,
            scroll_y: 0,
            text_settings: None,
            has_layout_prefs: false,
        });
    }
    if fields.len() < 11 || fields[3] != "v2" {
        return None;
    }
    let path = PathBuf::from(unescape_field(fields[0]));
    if path.as_os_str().is_empty() {
        return None;
    }
    let chapter: u16 = fields[1].trim().parse().ok()?;
    let char_offset = if fields[2].trim() == "-" { None } else { Some(fields[2].trim().parse().ok()?) };
    let page: usize = fields[4].trim().parse().ok()?;
    let zoom: u32 = fields[5].trim().parse::<u32>().ok()?.clamp(25, 900);
    let rot_raw: u16 = fields[6].trim().parse().ok()?;
    let rotation = if matches!(rot_raw, 0 | 90 | 180 | 270) { rot_raw } else { 0 };
    let (continuous, book_view, cover_alone) = parse_view_flags(fields[7].trim());
    let scroll_x: i64 = fields[8].trim().parse().ok()?;
    let scroll_y: i64 = fields[9].trim().parse().ok()?;
    let text_settings = parse_text_settings_tok(fields[10].trim());
    Some(LastPosEntry {
        path,
        chapter,
        char_offset,
        page,
        zoom_percent: zoom,
        rotation,
        continuous,
        book_view,
        cover_alone,
        scroll_x,
        scroll_y,
        text_settings,
        has_layout_prefs: true,
    })
}

fn parse_view_flags(s: &str) -> (bool, bool, bool) {
    let b = s.as_bytes();
    if b.len() == 3 {
        (b[0] != b'0', b[1] == b'1', b[2] != b'0')
    } else {
        (true, false, true)
    }
}

fn parse_text_settings_tok(s: &str) -> Option<TextViewSettings> {
    if s == "-" || s.is_empty() {
        return None;
    }
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 4 {
        return None;
    }
    let sz: f32 = parts[0].parse().ok()?;
    if !sz.is_finite() {
        return None;
    }
    Some(TextViewSettings {
        font_size_pt: sz.clamp(8.0, 24.0),
        wrap_lines: parts[1] != "0",
        serif: parts[2] == "1",
        monospace: parts[3] == "1",
    })
}

pub fn format_lastpos_entry(e: &LastPosEntry) -> String {
    let path_str = e.path.to_string_lossy();
    if !e.has_layout_prefs {
        return format!("{}\t{}\t{}\n", escape_field(&path_str), e.chapter, e.char_offset.unwrap_or(0));
    }
    let off_tok = e.char_offset.map_or_else(|| "-".to_string(), |o| o.to_string());
    let vf = format!(
        "{}{}{}",
        u8::from(e.continuous),
        u8::from(e.book_view),
        u8::from(e.cover_alone)
    );
    let ts_tok = match e.text_settings {
        Some(ts) => format!(
            "{:.1},{},{},{}",
            ts.font_size_pt.clamp(8.0, 24.0),
            u8::from(ts.wrap_lines),
            u8::from(ts.serif),
            u8::from(ts.monospace)
        ),
        None => "-".to_string(),
    };
    format!(
        "{}\t{}\t{off_tok}\tv2\t{}\t{}\t{}\t{vf}\t{}\t{}\t{ts_tok}\n",
        escape_field(&path_str),
        e.chapter,
        e.page,
        e.zoom_percent.clamp(25, 900),
        e.rotation,
        e.scroll_x,
        e.scroll_y
    )
}

/// Parse all entries cleanly (preserving order, dropping corrupt lines & duplicate paths).
pub fn parse_lastpos_all(text: &str) -> Vec<LastPosEntry> {
    let mut out: Vec<LastPosEntry> = Vec::new();
    for line in text.lines() {
        let Some(entry) = parse_lastpos_line(line) else { continue };
        if !out.iter().any(|existing| paths_equal(&existing.path, &entry.path)) {
            out.push(entry);
        }
    }
    out.truncate(MAX_LASTPOS_ENTRIES);
    out
}

pub fn format_lastpos_all(entries: &[LastPosEntry]) -> String {
    let mut out = String::new();
    for e in entries.iter().take(MAX_LASTPOS_ENTRIES) {
        out.push_str(&format_lastpos_entry(e));
    }
    out
}

pub fn find_lastpos(entries: &[LastPosEntry], doc_path: &Path) -> Option<LastPosEntry> {
    entries.iter().find(|e| paths_equal(&e.path, doc_path)).cloned()
}

/// Insert or update entries in MRU order (newest at index 0), capping at `MAX_LASTPOS_ENTRIES` (300).
pub fn upsert_lastpos_batch(existing_text: &str, updates: &[LastPosEntry]) -> String {
    let mut items = parse_lastpos_all(existing_text);
    for upd in updates {
        let clean_path = normalize_path(&upd.path);
        let mut entry = upd.clone();
        entry.path = clean_path.clone();
        items.retain(|e| !paths_equal(&e.path, &clean_path));
        items.insert(0, entry);
    }
    items.truncate(MAX_LASTPOS_ENTRIES);
    format_lastpos_all(&items)
}

pub fn load_lastpos_entry(doc_path: &Path) -> Option<LastPosEntry> {
    let file = lastpos_file_path()?;
    let text = fs::read_to_string(&file).ok()?;
    let items = parse_lastpos_all(&text);
    find_lastpos(&items, &normalize_path(doc_path))
}

pub fn save_lastpos_entries(updates: &[LastPosEntry]) -> Result<(), String> {
    if updates.is_empty() {
        return Ok(());
    }
    let Some(file) = lastpos_file_path() else {
        return Err("Cannot resolve %APPDATA% for lastpos storage.".to_string());
    };
    let existing = fs::read_to_string(&file).unwrap_or_default();
    let updated = upsert_lastpos_batch(&existing, updates);
    if existing == updated {
        return Ok(());
    }
    write_text_atomic(&file, &updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_legacy_epub_and_full_v2_entries() {
        let legacy = format!("{}\t4\t9876\n", escape_field(r"C:\Books\novel.epub"));
        let items = parse_lastpos_all(&legacy);
        let got = find_lastpos(&items, Path::new(r"c:\books\novel.epub")).unwrap();
        assert_eq!(got.chapter, 4);
        assert_eq!(got.char_offset, Some(9876));
        assert!(!got.has_layout_prefs);

        let full = LastPosEntry {
            path: PathBuf::from(r"C:\Docs\notes.md"),
            chapter: 0,
            char_offset: Some(12345),
            page: 7,
            zoom_percent: 150,
            rotation: 90,
            continuous: false,
            book_view: true,
            cover_alone: false,
            scroll_x: -12,
            scroll_y: 340,
            text_settings: Some(TextViewSettings {
                font_size_pt: 14.0,
                wrap_lines: false,
                serif: true,
                monospace: false,
            }),
            has_layout_prefs: true,
        };
        let encoded = format_lastpos_entry(&full);
        let round = parse_lastpos_line(encoded.trim_end()).unwrap();
        assert_eq!(round, full);
    }

    #[test]
    fn enforces_300_entry_lru_eviction() {
        let mut text = String::new();
        for i in 0..300 {
            let e = LastPosEntry {
                path: PathBuf::from(format!(r"C:\docs\doc_{i}.pdf")),
                chapter: 0,
                char_offset: None,
                page: i,
                zoom_percent: 100,
                rotation: 0,
                continuous: true,
                book_view: false,
                cover_alone: true,
                scroll_x: 0,
                scroll_y: 0,
                text_settings: None,
                has_layout_prefs: true,
            };
            text = upsert_lastpos_batch(&text, &[e]);
        }
        assert_eq!(parse_lastpos_all(&text).len(), 300);

        // Re-touch doc_0 (currently oldest/LRU at index 299) -> moves to MRU; doc_1 becomes LRU.
        let touch0 = LastPosEntry {
            path: PathBuf::from(r"C:\docs\doc_0.pdf"),
            chapter: 0,
            char_offset: None,
            page: 42,
            zoom_percent: 125,
            rotation: 0,
            continuous: true,
            book_view: false,
            cover_alone: true,
            scroll_x: 0,
            scroll_y: 100,
            text_settings: None,
            has_layout_prefs: true,
        };
        text = upsert_lastpos_batch(&text, &[touch0]);

        // Add 301st document -> drops doc_1 (LRU), keeps doc_0.
        let extra = LastPosEntry {
            path: PathBuf::from(r"C:\docs\doc_new.pdf"),
            chapter: 0,
            char_offset: None,
            page: 1,
            zoom_percent: 100,
            rotation: 0,
            continuous: true,
            book_view: false,
            cover_alone: true,
            scroll_x: 0,
            scroll_y: 0,
            text_settings: None,
            has_layout_prefs: true,
        };
        text = upsert_lastpos_batch(&text, &[extra]);
        let all = parse_lastpos_all(&text);
        assert_eq!(all.len(), 300);
        assert!(find_lastpos(&all, Path::new(r"C:\docs\doc_0.pdf")).is_some());
        assert!(find_lastpos(&all, Path::new(r"C:\docs\doc_1.pdf")).is_none());
        assert!(find_lastpos(&all, Path::new(r"C:\docs\doc_new.pdf")).is_some());
    }

    #[test]
    fn prefs_remember_position_and_reopen_session_roundtrip_independently() {
        let def = Prefs::default();
        assert!(def.remember_position);
        assert!(!def.reopen_session);

        for (rem, reo) in [(true, true), (true, false), (false, true), (false, false)] {
            let p = Prefs {
                remember_position: rem,
                reopen_session: reo,
                zoom_wheel_speed: 1.5,
                zoom_pinch_speed: 0.75,
                scroll_wheel_speed: 2.0,
                scroll_touchpad_speed: 0.5,
                search_engine: SearchEngine::DuckDuckGo,
                custom_search_url: "https://example.com/?q={query}".to_string(),
                reading_mode: ReadingMode::Dark,
                asked_default_reader: false,
            };
            let formatted = format_prefs(&p);
            let parsed = parse_prefs(&formatted);
            assert_eq!(parsed.remember_position, rem);
            assert_eq!(parsed.reopen_session, reo);
            assert!((parsed.zoom_wheel_speed - 1.5).abs() < 1e-3);
            assert_eq!(parsed.search_engine, SearchEngine::DuckDuckGo);
            assert_eq!(parsed.custom_search_url, "https://example.com/?q={query}");
        }

        // Existing saved prefs.txt variants migrate seamlessly.
        let legacy_on = parse_prefs("remember_position=true\nreopen_session=yes\n");
        assert!(legacy_on.remember_position);
        assert!(legacy_on.reopen_session);

        let legacy_off = parse_prefs("remember_position=0\nreopen_session=off\n");
        assert!(!legacy_off.remember_position);
        assert!(!legacy_off.reopen_session);
    }
}
