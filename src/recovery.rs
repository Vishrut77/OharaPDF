//! Crash-recovery persistence of unsaved annotations under `%APPDATA%\pdf_spike\recovery\`.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use winit::event_loop::EventLoopProxy;

use crate::AppEvent;
use crate::annot::{
    AnnotKind, AnnotState, Annotation, Color, TabAnnotations, clamp_note_size_pt,
    DEFAULT_TEXTBOX_FONT_PT, DEFAULT_TEXTBOX_SIZE_PT, DEFAULT_TEXTBOX_TEXT, MIN_TEXTBOX_H_PT,
    MIN_TEXTBOX_W_PT,
};
use crate::document::TextBox;
use crate::menu;
use crate::tabs::normalize_path;

const RECOVERY_INTERVAL_SECS: u64 = 30;

/// Compute the deterministic recovery file path for `doc_path`.
pub fn recovery_path(doc_path: &Path) -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    let norm = normalize_path(doc_path);
    let key = norm.to_string_lossy().to_ascii_lowercase();
    let hash = fnv1a_64(key.as_bytes());
    Some(PathBuf::from(appdata).join("OharaPDF").join("recovery").join(format!("{hash:016x}.txt")))
}

/// Delete the recovery file for `doc_path` if present.
pub fn delete_recovery(doc_path: &Path) {
    if let Some(p) = recovery_path(doc_path) {
        let _ = fs::remove_file(p);
    }
}

/// Return true if a valid recovery file exists for `doc_path` that is newer than `doc_path`.
pub fn has_newer_recovery(doc_path: &Path) -> bool {
    let Some(rec) = recovery_path(doc_path) else { return false };
    let Ok(rm) = fs::metadata(&rec) else { return false };
    let Ok(dm) = fs::metadata(doc_path) else { return false };
    let (Ok(rt), Ok(dt)) = (rm.modified(), dm.modified()) else { return false };
    rt > dt && rm.len() > 0 && rt >= SystemTime::UNIX_EPOCH
}

/// Atomically persist all unsaved changes in `items` for `doc_path`.
pub fn save_recovery(doc_path: &Path, items: &[Annotation]) -> Result<(), String> {
    let Some(dst) = recovery_path(doc_path) else { return Ok(()) };
    let changed: Vec<&Annotation> = items.iter().filter(|a| a.state != AnnotState::Unchanged).collect();
    if changed.is_empty() {
        let _ = fs::remove_file(&dst);
        return Ok(());
    }
    if let Some(dir) = dst.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Recovery mkdir failed: {e}"))?;
    }
    let body = serialize_recovery(doc_path, &changed);
    let tmp = dst.with_extension(format!("tmp.{}", std::process::id()));
    {
        let mut f = File::create(&tmp).map_err(|e| format!("Recovery write failed: {e}"))?;
        f.write_all(body.as_bytes()).map_err(|e| format!("Recovery write failed: {e}"))?;
        let _ = f.sync_all();
    }
    menu::replace_file_atomic(&tmp, &dst).or_else(|_| fs::rename(&tmp, &dst).map_err(|e| e.to_string()))
}

/// Parse saved recovery items for `doc_path` from `%APPDATA%\pdf_spike\recovery\`.
pub fn load_recovery(doc_path: &Path) -> Result<Vec<Annotation>, String> {
    let Some(src) = recovery_path(doc_path) else { return Ok(Vec::new()) };
    let raw = fs::read_to_string(&src).map_err(|e| format!("Could not read recovery file: {e}"))?;
    parse_recovery(&raw)
}

pub fn serialize_recovery(doc_path: &Path, items: &[&Annotation]) -> String {
    let mut out = format!("V1\nPATH:{}\n", escape_field(&normalize_path(doc_path).to_string_lossy()));
    for a in items {
        let k = match a.kind {
            AnnotKind::Highlight => 'H',
            AnnotKind::Underline => 'U',
            AnnotKind::StrikeOut => 'S',
            AnnotKind::Squiggly => 'Q',
            AnnotKind::Ink => 'I',
            AnnotKind::Note => 'N',
            AnnotKind::TextBox => 'T',
        };
        let st = match a.state {
            AnnotState::New => 'N',
            AnnotState::Modified => 'M',
            AnnotState::Deleted => 'D',
            AnnotState::Unchanged => 'U',
        };
        let pref = a.pdf_ref.map_or_else(|| "-".to_string(), |(n, g)| format!("{n}:{g}"));
        let quads = encode_quads(&a.quads);
        let strokes = encode_strokes(&a.strokes);
        out.push_str(&format!(
            "{k}|{st}|{}|{pref}|{},{},{}|{:.3}|{}|{:.3},{:.3},{:.3}|{}|{}|{quads}|{strokes}|{:.3},{:.3},{},{},{},{},{},{:.3}\n",
            a.page,
            a.color.r,
            a.color.g,
            a.color.b,
            a.thickness,
            u8::from(a.is_highlighter),
            a.note_pos.0,
            a.note_pos.1,
            a.note_size,
            escape_field(&a.note_date),
            escape_field(&a.note_text),
            a.box_size.0,
            a.box_size.1,
            a.text_color.r,
            a.text_color.g,
            a.text_color.b,
            u8::from(a.no_fill),
            u8::from(a.no_border),
            a.font_size,
        ));
    }
    out
}

pub fn parse_recovery(raw: &str) -> Result<Vec<Annotation>, String> {
    let mut lines = raw.lines();
    if lines.next() != Some("V1") {
        return Err("Unsupported recovery format version.".to_string());
    }
    let mut out = Vec::new();
    for line in lines {
        if line.starts_with("PATH:") || line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('|').collect();
        if cols.len() < 12 {
            continue;
        }
        let kind = match cols[0] {
            "H" => AnnotKind::Highlight,
            "U" => AnnotKind::Underline,
            "S" => AnnotKind::StrikeOut,
            "Q" => AnnotKind::Squiggly,
            "I" => AnnotKind::Ink,
            "N" => AnnotKind::Note,
            "T" => AnnotKind::TextBox,
            _ => continue,
        };
        let state = match cols[1] {
            "N" => AnnotState::New,
            "M" => AnnotState::Modified,
            "D" => AnnotState::Deleted,
            _ => continue,
        };
        let Ok(page) = cols[2].parse::<usize>() else { continue };
        let pdf_ref = if cols[3] == "-" {
            None
        } else if let Some((n, g)) = cols[3].split_once(':') {
            n.parse::<u32>().ok().zip(g.parse::<u16>().ok())
        } else {
            None
        };
        let rgb: Vec<u8> = cols[4].split(',').filter_map(|s| s.parse().ok()).collect();
        if rgb.len() != 3 {
            continue;
        }
        let thickness = cols[5].parse::<f32>().unwrap_or(1.0);
        let is_highlighter = cols[6] == "1";
        let np: Vec<f32> = cols[7].split(',').filter_map(|s| s.parse().ok()).collect();
        let note_pos = if np.len() >= 2 { (np[0], np[1]) } else { (0.0, 0.0) };
        let note_size = clamp_note_size_pt(np.get(2).copied().unwrap_or(20.0));
        let tb: Vec<f32> = cols
            .get(12)
            .map(|s| s.split(',').filter_map(|v| v.parse().ok()).collect())
            .unwrap_or_default();
        let box_size = if tb.len() >= 2 {
            (tb[0].max(MIN_TEXTBOX_W_PT), tb[1].max(MIN_TEXTBOX_H_PT))
        } else {
            DEFAULT_TEXTBOX_SIZE_PT
        };
        let text_color = if tb.len() >= 5 {
            Color::rgb(tb[2] as u8, tb[3] as u8, tb[4] as u8)
        } else {
            DEFAULT_TEXTBOX_TEXT
        };
        let no_fill = tb.get(5).copied().unwrap_or(0.0) > 0.5;
        let no_border = tb.get(6).copied().unwrap_or(0.0) > 0.5;
        let font_size = tb.get(7).copied().unwrap_or(DEFAULT_TEXTBOX_FONT_PT).clamp(6.0, 72.0);
        out.push(Annotation {
            id: 0,
            pdf_ref,
            state,
            page,
            kind,
            quads: decode_quads(cols[10]),
            strokes: decode_strokes(cols[11]),
            thickness,
            color: Color::rgb(rgb[0], rgb[1], rgb[2]),
            is_highlighter,
            note_pos,
            note_size,
            note_text: unescape_field(cols[9]),
            note_date: unescape_field(cols[8]),
            box_size,
            text_color,
            no_fill,
            no_border,
            font_size,
        });
    }
    Ok(out)
}

/// Apply restored annotations into `annots`, matching PDF annotations via `pdf_ref`.
pub fn apply_restored(annots: &mut TabAnnotations, recovered: Vec<Annotation>, doc_load_fn: &dyn Fn(usize) -> Vec<crate::annot_read::LoadedAnnot>) {
    for item in &recovered {
        if item.pdf_ref.is_some() && annots.needs_page_load(item.page) {
            annots.insert_loaded_for_page(item.page, doc_load_fn(item.page));
        }
    }
    annots.apply_recovered_items(recovered);
}

/// Event-driven 30s ticker (sleeps indefinitely while no tab is dirty, preserving 0% idle CPU).
pub struct RecoveryTicker {
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl RecoveryTicker {
    pub fn spawn(proxy: EventLoopProxy<AppEvent>) -> Self {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let bg = Arc::clone(&state);
        let _ = std::thread::Builder::new().name("recovery-timer".into()).spawn(move || {
            let (lock, cv) = &*bg;
            let mut dirty = match lock.lock() {
                Ok(g) => g,
                Err(_) => return,
            };
            loop {
                while !*dirty {
                    dirty = match cv.wait(dirty) {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                }
                let (next, timed_out) = match cv.wait_timeout(dirty, Duration::from_secs(RECOVERY_INTERVAL_SECS)) {
                    Ok(res) => res,
                    Err(_) => return,
                };
                dirty = next;
                if timed_out.timed_out() && *dirty {
                    let _ = proxy.send_event(AppEvent::RecoveryTick);
                }
            }
        });
        Self { state }
    }

    pub fn set_dirty(&self, dirty: bool) {
        if let Ok(mut guard) = self.state.0.lock() {
            if *guard != dirty {
                *guard = dirty;
                self.state.1.notify_all();
            }
        }
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\p"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

fn unescape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('p') => out.push('|'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(o) => out.push(o),
                None => break,
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn encode_quads(quads: &[TextBox]) -> String {
    quads
        .iter()
        .map(|q| format!("{:.2},{:.2},{:.2},{:.2}", q.x, q.y, q.width, q.height))
        .collect::<Vec<_>>()
        .join(";")
}

fn decode_quads(s: &str) -> Vec<TextBox> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(';')
        .filter_map(|part| {
            let n: Vec<f32> = part.split(',').filter_map(|x| x.parse().ok()).collect();
            (n.len() == 4).then_some(TextBox { x: n[0], y: n[1], width: n[2], height: n[3] })
        })
        .collect()
}

fn encode_strokes(strokes: &[Vec<(f32, f32)>]) -> String {
    strokes
        .iter()
        .map(|st| st.iter().map(|(x, y)| format!("{x:.2},{y:.2}")).collect::<Vec<_>>().join(":"))
        .collect::<Vec<_>>()
        .join(";")
}

fn decode_strokes(s: &str) -> Vec<Vec<(f32, f32)>> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(';')
        .map(|st| {
            st.split(':')
                .filter_map(|pt| {
                    let (x, y) = pt.split_once(',')?;
                    Some((x.parse().ok()?, y.parse().ok()?))
                })
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_serialized_annotations_with_unicode_and_pipes() {
        let note = Annotation {
            id: 7,
            pdf_ref: None,
            state: AnnotState::New,
            page: 2,
            kind: AnnotKind::Note,
            quads: Vec::new(),
            strokes: Vec::new(),
            thickness: 1.0,
            color: Color::rgb(255, 235, 59),
            is_highlighter: false,
            note_pos: (120.5, 340.25),
            note_size: 28.0,
            note_text: "Line 1 | हिन्दी & ગુજરાતી\nLine 2 \\ slash".to_string(),
            note_date: "2026-12-09".to_string(),
            box_size: DEFAULT_TEXTBOX_SIZE_PT,
            text_color: DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: DEFAULT_TEXTBOX_FONT_PT,
        };
        let hl = Annotation {
            id: 8,
            pdf_ref: Some((12, 0)),
            state: AnnotState::Modified,
            page: 0,
            kind: AnnotKind::Highlight,
            quads: vec![TextBox { x: 10.0, y: 20.0, width: 100.0, height: 14.0 }],
            strokes: Vec::new(),
            thickness: 1.0,
            color: Color::rgb(255, 200, 0),
            is_highlighter: false,
            note_pos: (0.0, 0.0),
            note_size: 20.0,
            note_text: String::new(),
            note_date: String::new(),
            box_size: DEFAULT_TEXTBOX_SIZE_PT,
            text_color: DEFAULT_TEXTBOX_TEXT,
            no_fill: false,
            no_border: false,
            font_size: DEFAULT_TEXTBOX_FONT_PT,
        };
        let txt = serialize_recovery(Path::new("C:\\test\\doc.pdf"), &[&note, &hl]);
        let parsed = parse_recovery(&txt).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].note_text, note.note_text);
        assert_eq!(parsed[0].note_size, 28.0);
        assert_eq!(parsed[1].pdf_ref, Some((12, 0)));
        assert_eq!(parsed[1].state, AnnotState::Modified);
        assert_eq!(parsed[1].quads.len(), 1);
    }
}
