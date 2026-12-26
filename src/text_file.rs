use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};

/// Maximum flowing text file size (200 MB).
pub const MAX_TEXT_FILE_BYTES: u64 = 200 * 1024 * 1024;
const TAB_EXPANSION: &str = "    ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    WindowsAnsi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextLine {
    pub byte_start: u32,
    pub byte_end: u32,
    pub char_start: u32,
    pub is_ascii: bool,
}

#[derive(Clone, Debug)]
pub struct NormalizedText {
    pub text: String,
    pub lines: Vec<TextLine>,
}

/// Return whether `path` has a supported plain-text extension (`.txt`, `.log`, `.nfo`).
pub fn is_text_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "txt" | "log" | "nfo")
}

/// Read the first up-to-1024 bytes of `path` and report whether it begins with `%PDF-`.
pub fn has_pdf_header(head: &[u8]) -> bool {
    let slice = &head[..head.len().min(1024)];
    slice.windows(5).any(|w| w == b"%PDF-")
}

/// Read up to 1024 header bytes from `path` for content-first file type detection.
pub fn read_file_head(path: &Path) -> Result<(Vec<u8>, u64), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    let mut f = File::open(path).map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
    let mut buf = vec![0u8; 1024];
    let n = f.read(&mut buf).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    buf.truncate(n);
    Ok((buf, meta.len()))
}

/// Read and decode a plain-text file, refusing files larger than 200 MB.
pub fn load_text_file(path: &Path) -> Result<(NormalizedText, TextEncoding), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    if meta.len() > MAX_TEXT_FILE_BYTES {
        return Err(format!(
            "File is too large ({:.1} MB). Limit is 200 MB.",
            meta.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    let mut file = File::open(path).map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
    let mut bytes = crate::safe_alloc::try_vec_with_capacity(meta.len() as usize, "text file")?;
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
    let (decoded, enc) = detect_and_decode(&bytes)?;
    drop(bytes);
    Ok((normalize_lines_and_tabs(decoded), enc))
}

/// Decode raw bytes using BOM -> UTF-8 -> Windows ANSI fallback.
pub fn detect_and_decode(bytes: &[u8]) -> Result<(String, TextEncoding), String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let text = match std::str::from_utf8(rest) {
            Ok(s) => s.to_string(),
            Err(_) => String::from_utf8_lossy(rest).into_owned(),
        };
        return Ok((text, TextEncoding::Utf8Bom));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Ok((decode_utf16(rest, true), TextEncoding::Utf16Le));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Ok((decode_utf16(rest, false), TextEncoding::Utf16Be));
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Ok((s.to_string(), TextEncoding::Utf8));
    }
    let ansi = decode_windows_ansi(bytes)?;
    Ok((ansi, TextEncoding::WindowsAnsi))
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let u = if little_endian {
            u16::from_le_bytes([pair[0], pair[1]])
        } else {
            u16::from_be_bytes([pair[0], pair[1]])
        };
        units.push(u);
    }
    if bytes.len() % 2 == 1 {
        units.push(0xFFFD);
    }
    String::from_utf16_lossy(&units)
}

fn decode_windows_ansi(bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Ok(String::new());
    }
    let len_i32 = i32::try_from(bytes.len()).map_err(|_| "File is too large for ANSI conversion.".to_string())?;
    // Query UTF-16 output length for the current Windows ANSI code page (CP_ACP).
    let wlen = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len_i32, std::ptr::null_mut(), 0) };
    if wlen <= 0 {
        return Err("Failed to decode text using Windows ANSI code page.".to_string());
    }
    let mut wbuf = crate::safe_alloc::try_vec_with_capacity(wlen as usize, "ANSI text")?;
    wbuf.resize(wlen as usize, 0);
    // Convert bytes into UTF-16 code units using Win32 MultiByteToWideChar.
    let written = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len_i32, wbuf.as_mut_ptr(), wlen) };
    if written <= 0 {
        return Err("Failed to decode text using Windows ANSI code page.".to_string());
    }
    Ok(String::from_utf16_lossy(&wbuf[..written as usize]))
}

/// Normalize CRLF/CR line breaks to `\n` and expand tabs to 4 spaces while indexing lines.
pub fn normalize_lines_and_tabs(raw: String) -> NormalizedText {
    let text = if !raw.contains('\r') && !raw.contains('\t') {
        raw
    } else {
        expand_tabs_and_newlines(&raw)
    };
    let lines = index_lines(&text);
    NormalizedText { text, lines }
}

fn expand_tabs_and_newlines(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut it = raw.bytes().enumerate().peekable();
    let bytes = raw.as_bytes();
    while let Some((i, b)) = it.next() {
        match b {
            b'\r' => {
                if it.peek().is_some_and(|&(_, nb)| nb == b'\n') {
                    it.next();
                }
                out.push('\n');
            }
            b'\t' => out.push_str(TAB_EXPANSION),
            0x00..=0x7F => out.push(b as char),
            _ => {
                let ch = raw[i..].chars().next().unwrap_or('\u{FFFD}');
                let extra = ch.len_utf8() - 1;
                for _ in 0..extra {
                    it.next();
                }
                out.push(ch);
            }
        }
        let _ = bytes;
    }
    out
}

fn index_lines(text: &str) -> Vec<TextLine> {
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0usize;
    let mut char_pos = 0usize;
    let mut is_ascii = true;

    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let line_str = &text[start..i];
            let line_chars = if is_ascii { i - start } else { line_str.chars().count() };
            lines.push(TextLine {
                byte_start: start as u32,
                byte_end: i as u32,
                char_start: char_pos as u32,
                is_ascii,
            });
            char_pos += line_chars + 1;
            start = i + 1;
            is_ascii = true;
        } else if b >= 0x80 {
            is_ascii = false;
        }
    }
    lines.push(TextLine {
        byte_start: start as u32,
        byte_end: text.len() as u32,
        char_start: char_pos as u32,
        is_ascii,
    });
    lines.shrink_to_fit();
    lines
}

/// Wrap an ASCII line into `(rel_start, rel_end)` byte spans fitting `max_cols >= 1`.
pub fn wrap_ascii_line(line: &str, max_cols: usize) -> Vec<(usize, usize)> {
    let cols = max_cols.max(1);
    let len = line.len();
    if len <= cols {
        return vec![(0, len)];
    }
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < len {
        let rem = len - start;
        if rem <= cols {
            out.push((start, len));
            break;
        }
        let limit = start + cols;
        // Prefer breaking after a space within [start..limit].
        let mut break_at = None;
        for idx in (start..=limit).rev() {
            if idx < len && bytes[idx] == b' ' {
                break_at = Some(idx + 1);
                break;
            }
        }
        let end = match break_at {
            Some(pos) if pos > start && (pos - start) <= cols + 1 => pos,
            _ => limit,
        };
        let end_trimmed = trim_trailing_wrap_space(bytes, start, end);
        out.push((start, end_trimmed.max(start + 1)));
        start = skip_wrap_spaces(bytes, end, len);
    }
    if out.is_empty() {
        out.push((0, len));
    }
    out
}

fn trim_trailing_wrap_space(bytes: &[u8], start: usize, end: usize) -> usize {
    if end > start && bytes[end - 1] == b' ' {
        end - 1
    } else {
        end
    }
}

fn skip_wrap_spaces(bytes: &[u8], mut pos: usize, len: usize) -> usize {
    while pos < len && pos > 0 && bytes[pos - 1] == b' ' && bytes[pos] == b' ' {
        pos += 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_utf8_bom_utf16_le_be_and_ansi() {
        let (s, enc) = detect_and_decode(b"\xEF\xBB\xBFHello").unwrap();
        assert_eq!((s.as_str(), enc), ("Hello", TextEncoding::Utf8Bom));

        let mut le = vec![0xFF, 0xFE];
        for u in "हिन्दी 😊".encode_utf16() {
            le.extend_from_slice(&u.to_le_bytes());
        }
        let (s_le, enc_le) = detect_and_decode(&le).unwrap();
        assert_eq!(enc_le, TextEncoding::Utf16Le);
        assert_eq!(s_le, "हिन्दी 😊");

        let mut be = vec![0xFE, 0xFF];
        for u in "ગુજરાતી ABC".encode_utf16() {
            be.extend_from_slice(&u.to_be_bytes());
        }
        let (s_be, enc_be) = detect_and_decode(&be).unwrap();
        assert_eq!(enc_be, TextEncoding::Utf16Be);
        assert_eq!(s_be, "ગુજરાતી ABC");

        let (s_u8, enc_u8) = detect_and_decode("plain utf8".as_bytes()).unwrap();
        assert_eq!((s_u8.as_str(), enc_u8), ("plain utf8", TextEncoding::Utf8));

        let (s_ansi, enc_ansi) = detect_and_decode(&[b'A', 0xE9, b'B']).unwrap();
        assert_eq!(enc_ansi, TextEncoding::WindowsAnsi);
        assert!(s_ansi.starts_with('A') && s_ansi.ends_with('B') && s_ansi.chars().count() == 3);
    }

    #[test]
    fn normalizes_line_endings_and_tabs() {
        let norm = normalize_lines_and_tabs("a\tb\r\nc\rd\nहिन्दी".to_string());
        assert_eq!(norm.text, "a    b\nc\nd\nहिन्दी");
        assert_eq!(norm.lines.len(), 4);
        assert!(norm.lines[0].is_ascii);
        assert_eq!(&norm.text[norm.lines[0].byte_start as usize..norm.lines[0].byte_end as usize], "a    b");
        assert!(!norm.lines[3].is_ascii);
        assert_eq!(norm.lines[0].char_start, 0);
        assert_eq!(norm.lines[1].char_start, 7);
        assert_eq!(norm.lines[2].char_start, 9);
        assert_eq!(norm.lines[3].char_start, 11);
    }

    #[test]
    fn wraps_ascii_lines_by_words_and_chars() {
        let spans = wrap_ascii_line("hello world again", 11);
        let parts: Vec<&str> = spans.iter().map(|&(a, b)| &"hello world again"[a..b]).collect();
        assert_eq!(parts, vec!["hello world", "again"]);

        let long = wrap_ascii_line("abcdefghij", 4);
        let lparts: Vec<&str> = long.iter().map(|&(a, b)| &"abcdefghij"[a..b]).collect();
        assert_eq!(lparts, vec!["abcd", "efgh", "ij"]);
    }
}
