use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;

use memmap2::Mmap;

use crate::hayro_backend::MMAP_THRESHOLD_BYTES;

pub const MAX_ZIP_ENTRY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_EXPANSION_RATIO: usize = 200;

const SIG_LOCAL: u32 = 0x0403_4B50;
const SIG_CENTRAL: u32 = 0x0201_4B50;
const SIG_EOCD: u32 = 0x0605_4B50;
const SIG_ZIP64_EOCD_LOC: u32 = 0x0706_4B50;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

enum ZipBacking {
    Owned(Vec<u8>),
    Mapped(Mmap),
}

impl ZipBacking {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(v) => v.as_slice(),
            Self::Mapped(m) => &m[..],
        }
    }
}

#[derive(Clone, Debug)]
struct ZipEntryMeta {
    method: u16,
    comp_size: u32,
    uncomp_size: u32,
    local_hdr_off: u32,
}

/// Safe in-memory / memory-mapped ZIP reader that loads entries on demand without disk extraction.
pub struct ZipArchive {
    backing: Arc<ZipBacking>,
    entries: HashMap<String, ZipEntryMeta>,
}

impl ZipArchive {
    /// Open a ZIP archive from disk (owned bytes under 16 MB, FILE_SHARE_READ mmap at 16 MB+).
    pub fn open(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("Could not inspect '{}': {e}", path.display()))?;
        let len = crate::safe_alloc::check_file_len(meta.len(), "EPUB file")?;
        let backing = if len < MMAP_THRESHOLD_BYTES {
            let mut file = File::open(path).map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
            let mut bytes = crate::safe_alloc::try_vec_with_capacity(len as usize, "EPUB file")?;
            file.read_to_end(&mut bytes)
                .map_err(|e| format!("Could not read '{}': {e}", path.display()))?;
            ZipBacking::Owned(bytes)
        } else {
            // FILE_SHARE_READ (1) only so external writes/truncations cannot fault the mapping.
            let file = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(path)
                .map_err(|e| format!("Could not open '{}': {e}", path.display()))?;
            // SAFETY: File is opened read-only without write/delete sharing while mapped.
            let map = unsafe { Mmap::map(&file) }.map_err(|e| format!("Could not map '{}': {e}", path.display()))?;
            ZipBacking::Mapped(map)
        };
        Self::from_backing(Arc::new(backing))
    }

    /// Open a ZIP archive directly from raw bytes (used by tests and EPUB generation checks).
    #[cfg(test)]
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        Self::from_backing(Arc::new(ZipBacking::Owned(bytes)))
    }

    fn from_backing(backing: Arc<ZipBacking>) -> Result<Self, String> {
        let entries = parse_central_directory(backing.as_slice())?;
        Ok(Self { backing, entries })
    }

    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Return all entry names present in this archive.
    pub fn entry_names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    /// Read and decode entry `name` into memory with size and expansion-ratio guards.
    pub fn read_entry(&self, name: &str) -> Result<Vec<u8>, String> {
        let meta = self
            .entries
            .get(name)
            .ok_or_else(|| format!("Missing archive entry '{name}'."))?;
        read_local_entry(self.backing.as_slice(), name, meta)
    }

    /// Convenience UTF-8 reader for XML, XHTML, OPF, NCX, and CSS entries inside an EPUB.
    pub fn read_entry_text(&self, name: &str) -> Result<String, String> {
        let bytes = self.read_entry(name)?;
        String::from_utf8(bytes).map_err(|_| format!("Archive entry '{name}' is not valid UTF-8."))
    }
}

/// Detect whether `path` is an EPUB container (`PK\x03\x04` and `.epub` or `mimetype == application/epub+zip`).
pub fn is_epub_file(head: &[u8], path: &Path) -> bool {
    if !head.starts_with(b"PK\x03\x04") {
        return false;
    }
    if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("epub")) {
        return true;
    }
    header_has_epub_mimetype(head)
}

fn header_has_epub_mimetype(head: &[u8]) -> bool {
    if head.len() < 30 {
        return false;
    }
    let method = r_u16(head, 8);
    let comp_sz = r_u32(head, 18) as usize;
    let name_len = r_u16(head, 26) as usize;
    let extra_len = r_u16(head, 28) as usize;
    let name_end = 30 + name_len;
    let data_start = name_end + extra_len;
    if method != METHOD_STORED || head.len() < data_start + comp_sz {
        return false;
    }
    if &head[30..name_end] != b"mimetype" {
        return false;
    }
    head[data_start..data_start + comp_sz].trim_ascii() == b"application/epub+zip"
}

fn parse_central_directory(data: &[u8]) -> Result<HashMap<String, ZipEntryMeta>, String> {
    let eocd_off = find_eocd(data)?;
    if data.len() >= 20 && eocd_off >= 20 && r_u32(data, eocd_off - 20) == SIG_ZIP64_EOCD_LOC {
        return Err("ZIP64 archives are not supported.".to_string());
    }
    let disk_no = r_u16(data, eocd_off + 4);
    let cd_disk = r_u16(data, eocd_off + 6);
    let entries_disk = r_u16(data, eocd_off + 8);
    let total_entries = r_u16(data, eocd_off + 10);
    let cd_size = r_u32(data, eocd_off + 12);
    let cd_off = r_u32(data, eocd_off + 16);
    if disk_no != 0 || cd_disk != 0 || entries_disk != total_entries {
        return Err("Multi-disk ZIP archives are not supported.".to_string());
    }
    if total_entries == u16::MAX || cd_size == u32::MAX || cd_off == u32::MAX {
        return Err("ZIP64 archives are not supported.".to_string());
    }
    let cd_end = (cd_off as usize).checked_add(cd_size as usize).ok_or_else(|| "Corrupt ZIP central directory.".to_string())?;
    if cd_end > eocd_off || cd_end > data.len() {
        return Err("ZIP central directory extends past end of file.".to_string());
    }

    let mut map = HashMap::with_capacity(total_entries as usize);
    let mut pos = cd_off as usize;
    for _ in 0..total_entries {
        if pos + 46 > cd_end || r_u32(data, pos) != SIG_CENTRAL {
            return Err("Corrupt ZIP central directory entry.".to_string());
        }
        let method = r_u16(data, pos + 10);
        let comp_size = r_u32(data, pos + 20);
        let uncomp_size = r_u32(data, pos + 24);
        let name_len = r_u16(data, pos + 28) as usize;
        let extra_len = r_u16(data, pos + 30) as usize;
        let comment_len = r_u16(data, pos + 32) as usize;
        let local_hdr_off = r_u32(data, pos + 42);
        let next = pos + 46 + name_len + extra_len + comment_len;
        if next > cd_end {
            return Err("Truncated ZIP central directory entry.".to_string());
        }
        let raw_name = &data[pos + 46..pos + 46 + name_len];
        pos = next;
        if comp_size == u32::MAX || uncomp_size == u32::MAX || local_hdr_off == u32::MAX {
            return Err("ZIP64 entries are not supported.".to_string());
        }
        if let Ok(name) = std::str::from_utf8(raw_name) {
            if is_safe_entry_name(name) && !name.ends_with('/') {
                map.insert(
                    name.to_string(),
                    ZipEntryMeta { method, comp_size, uncomp_size, local_hdr_off },
                );
            }
        }
    }
    Ok(map)
}

fn find_eocd(data: &[u8]) -> Result<usize, String> {
    if data.len() < 22 {
        return Err("File is too small to be a ZIP/EPUB archive.".to_string());
    }
    let min_off = data.len().saturating_sub(22 + 65_535);
    let mut i = data.len() - 22;
    loop {
        if r_u32(data, i) == SIG_EOCD {
            let comment_len = r_u16(data, i + 20) as usize;
            if i + 22 + comment_len == data.len() {
                return Ok(i);
            }
        }
        if i <= min_off {
            break;
        }
        i -= 1;
    }
    Err("Missing ZIP End of Central Directory record.".to_string())
}

fn is_safe_entry_name(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') {
        return false;
    }
    let b = name.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return false;
    }
    if b.iter().any(|&c| c < 0x20 || c == b'\\') {
        return false;
    }
    !name.split('/').any(|seg| seg == "..")
}

fn read_local_entry(data: &[u8], name: &str, meta: &ZipEntryMeta) -> Result<Vec<u8>, String> {
    let off = meta.local_hdr_off as usize;
    if off + 30 > data.len() || r_u32(data, off) != SIG_LOCAL {
        return Err(format!("Corrupt local header for '{name}'."));
    }
    let uncomp = meta.uncomp_size as usize;
    let comp = meta.comp_size as usize;
    if uncomp > MAX_ZIP_ENTRY_BYTES {
        return Err(format!("ZIP entry '{name}' exceeds 64 MB limit."));
    }
    if comp == 0 && uncomp > 0 {
        return Err(format!("Invalid compressed size for '{name}'."));
    }
    if comp > 0 && uncomp > comp.saturating_mul(MAX_EXPANSION_RATIO) {
        return Err(format!("ZIP entry '{name}' exceeds 200:1 expansion ratio."));
    }

    let name_len = r_u16(data, off + 26) as usize;
    let extra_len = r_u16(data, off + 28) as usize;
    let payload_off = off + 30 + name_len + extra_len;
    let payload_end = payload_off.checked_add(comp).ok_or_else(|| format!("Overflow reading '{name}'."))?;
    if payload_end > data.len() {
        return Err(format!("Truncated data for '{name}'."));
    }
    let payload = &data[payload_off..payload_end];

    match meta.method {
        METHOD_STORED => {
            let mut out = crate::safe_alloc::try_vec_with_capacity(payload.len(), "ZIP stored entry")?;
            out.extend_from_slice(payload);
            Ok(out)
        }
        METHOD_DEFLATE => {
            let cap = MAX_ZIP_ENTRY_BYTES.min(comp.saturating_mul(MAX_EXPANSION_RATIO).max(256));
            let out = miniz_oxide::inflate::decompress_to_vec_with_limit(payload, cap)
                .map_err(|e| format!("Failed inflating '{name}': {e:?}"))?;
            if out.len() > MAX_ZIP_ENTRY_BYTES {
                return Err(format!("ZIP entry '{name}' exceeds 64 MB limit."));
            }
            if comp > 0 && out.len() > comp.saturating_mul(MAX_EXPANSION_RATIO) {
                return Err(format!("ZIP entry '{name}' exceeds 200:1 expansion ratio."));
            }
            Ok(out)
        }
        other => Err(format!("Unsupported ZIP compression method {other} for '{name}'.")),
    }
}

fn r_u16(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

fn r_u32(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

#[cfg(any(test, feature = "memstats"))]
pub(crate) mod test_zip_builder {
    pub fn build_zip(entries: &[(&str, &[u8], bool, bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        struct Cd {
            name: String,
            method: u16,
            flags: u16,
            comp: u32,
            uncomp: u32,
            hdr_off: u32,
        }
        let mut cds = Vec::new();
        for &(name, raw, deflate, use_desc) in entries {
            let hdr_off = out.len() as u32;
            let (method, comp_bytes) = if deflate {
                (8u16, miniz_oxide::deflate::compress_to_vec(raw, 6))
            } else {
                (0u16, raw.to_vec())
            };
            let flags: u16 = if use_desc { 0x0808 } else { 0x0800 };
            let comp = comp_bytes.len() as u32;
            let uncomp = raw.len() as u32;
            out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes()); // time/date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc
            out.extend_from_slice(&(if use_desc { 0 } else { comp }).to_le_bytes());
            out.extend_from_slice(&(if use_desc { 0 } else { uncomp }).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&comp_bytes);
            if use_desc {
                out.extend_from_slice(&0x0807_4B50u32.to_le_bytes());
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&comp.to_le_bytes());
                out.extend_from_slice(&uncomp.to_le_bytes());
            }
            cds.push(Cd { name: name.to_string(), method, flags, comp, uncomp, hdr_off });
        }
        let cd_off = out.len() as u32;
        for c in &cds {
            out.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&c.flags.to_le_bytes());
            out.extend_from_slice(&c.method.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&c.comp.to_le_bytes());
            out.extend_from_slice(&c.uncomp.to_le_bytes());
            out.extend_from_slice(&(c.name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&c.hdr_off.to_le_bytes());
            out.extend_from_slice(c.name.as_bytes());
        }
        let cd_size = out.len() as u32 - cd_off;
        out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(cds.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cds.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::test_zip_builder::build_zip;

    #[test]
    fn reads_stored_deflate_utf8_and_data_descriptors_ignoring_unsafe_paths() {
        let zip_bytes = build_zip(&[
            ("mimetype", b"application/epub+zip", false, false),
            ("OEBPS/ch1_हिंदी.xhtml", b"<p>Hello Deflate with descriptor</p>", true, true),
            ("../escape.txt", b"bad", false, false),
            ("/leading.txt", b"bad", false, false),
            ("C:drive.txt", b"bad", false, false),
        ]);
        assert!(is_epub_file(&zip_bytes, Path::new("book.bin")));
        let z = ZipArchive::from_bytes(zip_bytes).unwrap();
        assert_eq!(z.read_entry("mimetype").unwrap(), b"application/epub+zip");
        assert_eq!(z.read_entry_text("OEBPS/ch1_हिंदी.xhtml").unwrap(), "<p>Hello Deflate with descriptor</p>");
        assert!(!z.contains("../escape.txt"));
        assert!(!z.contains("/leading.txt"));
        assert!(!z.contains("C:drive.txt"));
    }

    #[test]
    fn rejects_zip_bomb_zip64_and_truncated_archives() {
        let bomb_raw = vec![0u8; 40_000];
        let bomb_zip = build_zip(&[("bomb.bin", &bomb_raw, true, false)]);
        let z = ZipArchive::from_bytes(bomb_zip).unwrap();
        let err = z.read_entry("bomb.bin").unwrap_err();
        assert!(err.contains("200:1"));

        let mut zip64 = build_zip(&[("a.txt", b"hi", false, false)]);
        let pos = zip64.len() - 14;
        zip64[pos..pos + 2].copy_from_slice(&u16::MAX.to_le_bytes());
        zip64[pos + 2..pos + 4].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(ZipArchive::from_bytes(zip64).err().unwrap().contains("ZIP64"));

        assert!(ZipArchive::from_bytes(vec![1, 2, 3, 4]).is_err());
    }
}
