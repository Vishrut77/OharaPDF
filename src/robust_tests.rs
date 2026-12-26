//! Headless robustness, bad-input, limit, mapped-file sharing, and 200x leak test suite.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::crash;
use crate::document::Document;
use crate::epub_doc::EpubDocument;
use crate::flow_doc::FlowDocument;
use crate::flow_layout::TextViewSettings;
use crate::hayro_backend::HayroDocument;
use crate::image_doc::ImageDocument;
use crate::zip_read::test_zip_builder::build_zip;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("pdf_spike_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        let _ = fs::create_dir_all(&p);
        Self(p)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next() as usize) % bound.max(1)
    }
}

fn open_any(path: &Path) -> Result<Box<dyn Document>, String> {
    crash::guard_call(|| crate::open_viewer_doc(path, None))
        .map_err(|p| format!("Caught panic: {p}"))?
}

fn exercise_open(path: &Path) -> Result<(), String> {
    let t0 = Instant::now();
    let doc = open_any(path)?;
    let n = doc.page_count();
    if n > 0 {
        let _ = crash::guard_call(|| doc.page_size(0, 0));
        let _ = crash::guard_call(|| doc.render_region(0, 1.0, 0, 0, 0, 256, 256, &[]));
        if doc.supports_text() {
            let _ = crash::guard_call(|| doc.page_text(0));
        }
    }
    assert!(t0.elapsed().as_secs_f64() < 10.0, "Slow open (>10s) for {}", path.display());
    Ok(())
}

fn build_pdf_with_pages(num_pages: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n");
    let mut offs = vec![0usize];
    // 1: Catalog, 2: Pages, 3: Font, 4..4+num_pages: Content, 4+num_pages..: Pages
    offs.push(out.len());
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    let mut kids = String::new();
    let first_page_id = 4 + num_pages;
    for i in 0..num_pages {
        if i > 0 {
            kids.push(' ');
        }
        kids.push_str(&format!("{} 0 R", first_page_id + i));
    }
    offs.push(out.len());
    out.extend_from_slice(format!("2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {num_pages} >>\nendobj\n").as_bytes());
    offs.push(out.len());
    out.extend_from_slice(b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");
    for i in 0..num_pages {
        let stream = format!("BT /F1 12 Tf 72 720 Td (Page {}) Tj ET", i + 1);
        offs.push(out.len());
        out.extend_from_slice(
            format!("{} 0 obj\n<< /Length {} >>\nstream\n{stream}\nendstream\nendobj\n", 4 + i, stream.len()).as_bytes(),
        );
    }
    for i in 0..num_pages {
        offs.push(out.len());
        out.extend_from_slice(
            format!(
                "{} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>\nendobj\n",
                first_page_id + i,
                4 + i
            )
            .as_bytes(),
        );
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offs.len()).as_bytes());
    for &o in &offs[1..] {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n", offs.len()).as_bytes());
    out
}

fn build_valid_png_bytes(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w.max(1), h.max(1), |x, y| {
        image::Rgb([((x * 17) % 255) as u8, ((y * 31) % 255) as u8, 180])
    });
    let mut cur = std::io::Cursor::new(Vec::new());
    img.write_to(&mut cur, image::ImageFormat::Png).unwrap();
    cur.into_inner()
}

fn build_valid_epub_bytes() -> Vec<u8> {
    let png = build_valid_png_bytes(16, 16);
    let container = br#"<?xml version="1.0"?><container version="1.0"><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
    let opf = br#"<?xml version="1.0"?><package version="3.0" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Test Book</dc:title></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/><item id="im" href="a.png" media-type="image/png"/></manifest><spine><itemref idref="c1"/></spine></package>"#;
    let nav = br#"<html><body><nav epub:type="toc"><ol><li><a href="ch1.xhtml">Ch 1</a></li></ol></nav></body></html>"#;
    let ch1 = br#"<html><body><h1>Chapter 1</h1><p>Hello EPUB robustness.</p><img src="a.png" alt="img"/></body></html>"#;
    build_zip(&[
        ("mimetype", b"application/epub+zip", false, false),
        ("META-INF/container.xml", container, true, false),
        ("OEBPS/content.opf", opf, true, false),
        ("OEBPS/nav.xhtml", nav, true, false),
        ("OEBPS/ch1.xhtml", ch1, true, false),
        ("OEBPS/a.png", &png, false, false),
    ])
}

fn run_common_corruptions(dir: &TempDir, ext: &str, valid: &[u8]) {
    let mut rng = Rng(0x5EED_CAFE_1234_5678);

    // 0-byte, 1-byte, random garbage
    for (label, bytes) in [
        ("empty", Vec::new()),
        ("one", vec![0x41]),
        ("garbage", (0..512).map(|_| rng.next() as u8).collect()),
    ] {
        let p = dir.path(&format!("{label}.{ext}"));
        fs::write(&p, &bytes).unwrap();
        let _ = exercise_open(&p);
    }

    // 20 truncation cuts
    for k in 1..=20 {
        let cut = (valid.len() * k) / 21;
        let p = dir.path(&format!("trunc_{k}.{ext}"));
        fs::write(&p, &valid[..cut.min(valid.len())]).unwrap();
        let _ = exercise_open(&p);
    }

    // 200 seeded single-byte and multi-byte corruptions
    let p_corrupt = dir.path(&format!("corrupt.{ext}"));
    for round in 0..200 {
        let mut buf = valid.to_vec();
        if !buf.is_empty() {
            let n_mut = if round % 2 == 0 { 1 } else { 1 + (round % 5) };
            for _ in 0..n_mut {
                let idx = rng.next_usize(buf.len());
                buf[idx] = (rng.next() & 0xFF) as u8;
            }
        }
        fs::write(&p_corrupt, &buf).unwrap();
        let _ = exercise_open(&p_corrupt);
    }
}

#[test]
fn part_c_common_bad_inputs_all_formats() {
    let dir = TempDir::new("common_bad");
    let pdf = build_pdf_with_pages(2);
    let png = build_valid_png_bytes(16, 16);
    let txt = b"Hello world\nLine 2\n".to_vec();
    let md = b"# Heading\n\nSome *markdown* text.\n".to_vec();
    let epub = build_valid_epub_bytes();

    run_common_corruptions(&dir, "pdf", &pdf);
    run_common_corruptions(&dir, "png", &png);
    run_common_corruptions(&dir, "txt", &txt);
    run_common_corruptions(&dir, "md", &md);
    run_common_corruptions(&dir, "epub", &epub);

    // Cross-extension swaps and wrong extensions with valid content
    let txt_as_pdf = dir.path("plain_text.pdf");
    fs::write(&txt_as_pdf, b"Just some plain text, not a PDF.").unwrap();
    assert!(open_any(&txt_as_pdf).is_err());

    let pdf_as_txt = dir.path("real_doc.txt");
    fs::write(&pdf_as_txt, &pdf).unwrap();
    assert_eq!(open_any(&pdf_as_txt).unwrap().page_count(), 2);

    let png_as_pdf = dir.path("img_in_disguise.pdf");
    fs::write(&png_as_pdf, &png).unwrap();
    assert_eq!(open_any(&png_as_pdf).unwrap().page_count(), 1);

    let pdf_as_xyz = dir.path("valid.xyz");
    fs::write(&pdf_as_xyz, &pdf).unwrap();
    assert_eq!(open_any(&pdf_as_xyz).unwrap().page_count(), 2);
}

#[test]
fn part_c_pdf_extras() {
    let dir = TempDir::new("pdf_extras");

    // 1. Page tree loop & lying /Count
    let loop_pdf = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
        2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 999 >>\nendobj\n\
        3 0 obj\n<< /Type /Pages /Kids [2 0 R 4 0 R] /Count 1 >>\nendobj\n\
        4 0 obj\n<< /Type /Page /Parent 3 0 R /MediaBox [0 0 595 842] >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
    let p_loop = dir.path("loop.pdf");
    fs::write(&p_loop, loop_pdf).unwrap();
    let _ = exercise_open(&p_loop);

    // 2. 0 pages
    let zero_pdf = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [] /Count 0 >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
    let p_zero = dir.path("zero.pdf");
    fs::write(&p_zero, zero_pdf).unwrap();
    assert!(open_any(&p_zero).is_err());

    // 3. 10,000 pages
    let p_10k = dir.path("tenk.pdf");
    fs::write(&p_10k, build_pdf_with_pages(10_000)).unwrap();
    let t0 = Instant::now();
    let d10k = open_any(&p_10k).unwrap();
    assert_eq!(d10k.page_count(), 10_000);
    assert!(t0.elapsed().as_secs_f64() < 10.0);

    // 4. 14400 x 14400 pt page
    let big_page = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 14400 14400] >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
    let p_big = dir.path("big14400.pdf");
    fs::write(&p_big, big_page).unwrap();
    let d_big = open_any(&p_big).unwrap();
    assert_eq!(d_big.page_size(0, 0), (14_400.0, 14_400.0));
    let bmp = d_big.render_region(0, 1.0, 0, 0, 0, 200, 200, &[]).unwrap();
    assert_eq!(bmp.width, 200);

    // 5. Deep nesting of `q` operators + missing font + self-referencing object + huge image dict
    let deep_q = format!("{} {} {}", "q ".repeat(500), "/MissingFont 12 Tf (hi) Tj", "Q ".repeat(500));
    let complex_pdf = format!(
        "%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
         2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
         3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>\nendobj\n\
         4 0 obj\n<< /Length {} >>\nstream\n{deep_q}\n/Im1 Do\nendstream\nendobj\n\
         5 0 obj\n<< /Type /XObject /Subtype /Image /Width 20000 /Height 20000 /BitsPerComponent 8 /ColorSpace /DeviceRGB /Length 3 >>\nstream\n\x00\x00\x00\nendstream\nendobj\n\
         6 0 obj\n<< /Self 6 0 R >>\nendobj\n\
         trailer\n<< /Root 1 0 R >>\n%%EOF\n",
        deep_q.len() + 8
    );
    let p_complex = dir.path("complex.pdf");
    fs::write(&p_complex, complex_pdf.as_bytes()).unwrap();
    let _ = exercise_open(&p_complex);

    // 6. Password-protected PDF exact message
    let mut enc_pdf = build_pdf_with_pages(1);
    let enc_s = String::from_utf8_lossy(&enc_pdf).replace(
        "/Root 1 0 R >>",
        "/Root 1 0 R /Encrypt << /Filter /Standard /V 2 /R 3 /O (01234567890123456789012345678901) /U (01234567890123456789012345678901) /P -4 >> >>",
    );
    enc_pdf = enc_s.into_bytes();
    let p_enc = dir.path("locked.pdf");
    fs::write(&p_enc, &enc_pdf).unwrap();
    let err_enc = open_any(&p_enc).err().unwrap();
    assert_eq!(err_enc, "This PDF is password protected. Password protected PDFs are not supported yet.");

    // 7. Junk before %PDF- header + missing xref
    let mut junk = vec![b'J'; 400];
    junk.extend_from_slice(&build_pdf_with_pages(1));
    let p_junk = dir.path("junk_prefix.pdf");
    fs::write(&p_junk, &junk).unwrap();
    println!("PDF_JUNK_PREFIX_RES={:?}", exercise_open(&p_junk));

    let no_xref = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n";
    let p_no_xref = dir.path("no_xref.pdf");
    fs::write(&p_no_xref, no_xref).unwrap();
    println!("PDF_NO_XREF_RES={:?}", exercise_open(&p_no_xref));
    println!("PDF_LOOP_RES={:?}", exercise_open(&p_loop));
    println!("PDF_COMPLEX_RES={:?}", exercise_open(&p_complex));
}

#[test]
fn part_c_picture_extras() {
    let dir = TempDir::new("img_extras");

    // 1x1 PNG
    let p1 = dir.path("1x1.png");
    fs::write(&p1, build_valid_png_bytes(1, 1)).unwrap();
    assert_eq!(ImageDocument::open(&p1).unwrap().page_size(0, 0), (0.75, 0.75));

    // 0-width PNG (patch IHDR width bytes 16..20 -> 0)
    let mut p0_bytes = build_valid_png_bytes(4, 4);
    p0_bytes[16..20].copy_from_slice(&0u32.to_be_bytes());
    let p0 = dir.path("zero_w.png");
    fs::write(&p0, &p0_bytes).unwrap();
    assert!(ImageDocument::open(&p0).is_err());

    // 32768 x 1 PNG
    let p_wide = dir.path("wide_32768.png");
    fs::write(&p_wide, build_valid_png_bytes(32_768, 1)).unwrap();
    assert!(ImageDocument::open(&p_wide).is_ok());

    // 20000 x 20000 PNG (patch IHDR to claim 20000x20000 -> exceeds 200 MP limit!)
    let mut p_huge_bytes = build_valid_png_bytes(4, 4);
    p_huge_bytes[16..20].copy_from_slice(&20_000u32.to_be_bytes());
    p_huge_bytes[20..24].copy_from_slice(&20_000u32.to_be_bytes());
    let p_huge = dir.path("huge_20k.png");
    fs::write(&p_huge, &p_huge_bytes).unwrap();
    assert!(ImageDocument::open(&p_huge).is_err());

    // PNG bad chunk CRC
    let mut bad_crc = build_valid_png_bytes(8, 8);
    if let Some(b) = bad_crc.last_mut() {
        *b ^= 0xFF;
    }
    let p_crc = dir.path("bad_crc.png");
    fs::write(&p_crc, &bad_crc).unwrap();
    let _ = ImageDocument::open(&p_crc);

    // JPEG with bad/looping EXIF APP1 header
    let bad_exif: Vec<u8> = vec![
        0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x18, b'E', b'x', b'i', b'f', 0, 0, b'I', b'I', 42, 0, 8, 0, 0, 0, 0xFF, 0x7F,
        0x12, 0x01, 0x03, 0x00, 0xFF, 0xD9,
    ];
    let p_exif = dir.path("bad_exif.jpg");
    fs::write(&p_exif, &bad_exif).unwrap();
    let _ = ImageDocument::open(&p_exif);

    // GIF with 10,000 frames (generated compactly in memory)
    let mut gif = Vec::new();
    gif.extend_from_slice(b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xFF\xFF\xFF");
    for _ in 0..10_000 {
        gif.extend_from_slice(b"\x2C\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00");
    }
    gif.push(0x3B);
    let p_gif = dir.path("frames_10k.gif");
    fs::write(&p_gif, &gif).unwrap();
    let t0 = Instant::now();
    let _ = exercise_open(&p_gif);
    assert!(t0.elapsed().as_secs_f64() < 10.0);
}

#[test]
fn part_c_text_extras() {
    let dir = TempDir::new("txt_extras");

    // 1. Binary data as .txt + invalid UTF-8
    let p_bin = dir.path("binary.txt");
    let mut bin: Vec<u8> = (0u8..=255).cycle().take(65_536).collect();
    bin[0] = 0xFF;
    bin[1] = 0xFE; // note: also test pure invalid UTF-8 without BOM
    let p_inv = dir.path("invalid_utf8.txt");
    fs::write(&p_inv, vec![0xFFu8, 0x80, 0xC3, 0x28, 0x41, 0x42]).unwrap();
    assert!(FlowDocument::open_text(&p_inv, TextViewSettings::plain_text_default()).is_ok());

    fs::write(&p_bin, &bin).unwrap();
    assert!(FlowDocument::open_text(&p_bin, TextViewSettings::plain_text_default()).is_ok());

    // 2. BOM only (UTF-8, UTF-16LE, UTF-16BE)
    for (name, bom) in [
        ("bom8.txt", &[0xEFu8, 0xBB, 0xBF][..]),
        ("bom16le.txt", &[0xFFu8, 0xFE][..]),
        ("bom16be.txt", &[0xFEu8, 0xFF][..]),
    ] {
        let p = dir.path(name);
        fs::write(&p, bom).unwrap();
        let d = FlowDocument::open_text(&p, TextViewSettings::plain_text_default()).unwrap();
        assert_eq!(d.page_count(), 1);
    }

    // 3. File full of NUL characters
    let p_nul = dir.path("nuls.txt");
    fs::write(&p_nul, vec![0u8; 512 * 1024]).unwrap();
    assert!(FlowDocument::open_text(&p_nul, TextViewSettings::plain_text_default()).is_ok());

    // 4. 100 MB single line (< 10s, < 1 GB)
    let p_100m = dir.path("line_100mb.txt");
    {
        let mut f = File::create(&p_100m).unwrap();
        let chunk = vec![b'A'; 1024 * 1024];
        for _ in 0..100 {
            f.write_all(&chunk).unwrap();
        }
    }
    let t0 = Instant::now();
    let d100 = FlowDocument::open_text(&p_100m, TextViewSettings::plain_text_default()).unwrap();
    assert!(d100.page_count() >= 10_000);
    assert!(t0.elapsed().as_secs_f64() < 10.0, "100 MB single line took {:.2}s", t0.elapsed().as_secs_f64());
}

#[test]
fn part_c_markdown_extras() {
    let dir = TempDir::new("md_extras");

    // 1. 10,000 nested quote & list levels
    let mut nested = "> ".repeat(10_000);
    nested.push_str("Deep quote\n\n");
    for i in 0..2000 {
        nested.push_str(&"  ".repeat(i % 256));
        nested.push_str("- item\n");
    }
    let p_nest = dir.path("deep_nest.md");
    fs::write(&p_nest, &nested).unwrap();
    assert!(FlowDocument::open_markdown(&p_nest, TextViewSettings::markdown_default()).is_ok());

    // 2. Table with 1000 x 1000 cells -> clear error, no hang
    let mut big_tbl = String::from("|");
    for c in 0..1000 {
        big_tbl.push_str(&format!("C{c}|"));
    }
    big_tbl.push('\n');
    big_tbl.push('|');
    for _ in 0..1000 {
        big_tbl.push_str("---|");
    }
    big_tbl.push('\n');
    let row = format!("|{}", "x|".repeat(1000));
    for _ in 0..1000 {
        big_tbl.push_str(&row);
        big_tbl.push('\n');
    }
    let p_tbl = dir.path("table_1000x1000.md");
    fs::write(&p_tbl, &big_tbl).unwrap();
    let t0 = Instant::now();
    let res_tbl = FlowDocument::open_markdown(&p_tbl, TextViewSettings::markdown_default());
    assert!(res_tbl.is_err());
    assert!(t0.elapsed().as_secs_f64() < 10.0);

    // 3. 10,000 missing images
    let mut imgs = String::new();
    for i in 0..10_000 {
        imgs.push_str(&format!("![alt{i}](no_such_image_{i}.png)\n\n"));
    }
    let p_imgs = dir.path("imgs_10k.md");
    fs::write(&p_imgs, &imgs).unwrap();
    let t1 = Instant::now();
    assert!(FlowDocument::open_markdown(&p_imgs, TextViewSettings::markdown_default()).is_ok());
    assert!(t1.elapsed().as_secs_f64() < 10.0);

    // 4. Reference to 200 MB file as image
    let big_bin = dir.path("huge200.png");
    {
        let f = File::create(&big_bin).unwrap();
        f.set_len(200 * 1024 * 1024).unwrap();
    }
    let p_ref = dir.path("ref_200mb.md");
    fs::write(&p_ref, "![huge](huge200.png)\n").unwrap();
    assert!(FlowDocument::open_markdown(&p_ref, TextViewSettings::markdown_default()).is_ok());

    // 5. 100,000 links
    let mut links = String::with_capacity(2_500_000);
    for i in 0..100_000 {
        links.push_str(&format!("[k{i}](https://e.co/{i}) "));
        if i % 200 == 199 {
            links.push_str("\n\n");
        }
    }
    let p_links = dir.path("links_100k.md");
    fs::write(&p_links, &links).unwrap();
    let t2 = Instant::now();
    assert!(FlowDocument::open_markdown(&p_links, TextViewSettings::markdown_default()).is_ok());
    assert!(t2.elapsed().as_secs_f64() < 10.0);
}

#[test]
fn part_c_epub_extras() {
    let dir = TempDir::new("epub_extras");
    let s = TextViewSettings::epub_default();

    // 1. Zip bomb: 10 MB zero-filled entry compressed to ~10 KB (>200:1 expansion ratio) -> rejected cleanly
    let bomb_raw = vec![0u8; 10 * 1024 * 1024];
    let bomb_zip = build_zip(&[
        ("mimetype", b"application/epub+zip", false, false),
        ("META-INF/container.xml", &bomb_raw, true, false),
    ]);
    assert!(EpubDocument::open_bytes(bomb_zip, s).is_err());

    // 2. Missing OPF & spine pointing to missing files & TOC loop & path traversal
    let broken = build_zip(&[
        ("mimetype", b"application/epub+zip", false, false),
        ("../evil.xhtml", b"<html>bad</html>", false, false),
        ("META-INF/container.xml", br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#, true, false),
        ("OEBPS/content.opf", br#"<package><manifest><item id="n" href="nav.xhtml" properties="nav"/><item id="c" href="missing.xhtml"/></manifest><spine><itemref idref="c"/></spine></package>"#, true, false),
        ("OEBPS/nav.xhtml", br#"<html><body><nav epub:type="toc"><ol><li><a href="nav.xhtml">Self</a></li></ol></nav></body></html>"#, true, false),
    ]);
    assert!(EpubDocument::open_bytes(broken, s).is_err());

    // 3. Encrypted (DRM) entry -> exact message
    let drm = build_zip(&[
        ("mimetype", b"application/epub+zip", false, false),
        ("META-INF/encryption.xml", br#"<encryption><EncryptedData><EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/></EncryptedData></encryption>"#, true, false),
    ]);
    let drm_err = EpubDocument::open_bytes(drm, s).err().unwrap();
    assert_eq!(drm_err, "This book is protected (DRM) and cannot be opened.");

    // 4. 50 MB chapter
    let mut big_html = String::from("<html><body><p>");
    let block_text = "word ".repeat(2000);
    for _ in 0..5000 {
        big_html.push_str(&block_text);
    }
    big_html.push_str("</p></body></html>");
    let big_epub = build_zip(&[
        ("mimetype", b"application/epub+zip", false, false),
        ("META-INF/container.xml", br#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#, true, false),
        ("c.opf", br#"<package><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#, true, false),
        ("c.xhtml", big_html.as_bytes(), true, false),
    ]);
    let p50 = dir.path("chap50mb.epub");
    fs::write(&p50, &big_epub).unwrap();
    let t0 = Instant::now();
    let _ = exercise_open(&p50);
    assert!(t0.elapsed().as_secs_f64() < 10.0);
}

#[test]
fn part_b_mapped_file_share_read_blocks_external_overwrite() {
    let dir = TempDir::new("mmap_share");
    let big_pdf = dir.path("mapped_17mb.pdf");
    let mut bytes = build_pdf_with_pages(1);
    bytes.resize(17 * 1024 * 1024, b' ');
    fs::write(&big_pdf, &bytes).unwrap();

    // Open with HayroDocument (>= 16 MB triggers FILE_SHARE_READ mmap)
    let doc = HayroDocument::open(&big_pdf).unwrap();
    let ext_write = OpenOptions::new().write(true).open(&big_pdf);
    let err = ext_write.err().expect("External write to live mapped file must fail on Windows");
    assert_eq!(err.raw_os_error(), Some(32)); // ERROR_SHARING_VIOLATION
    println!("Verified FILE_SHARE_READ sharing violation: {err}");
    drop(doc);

    // Once doc (and mmap) is dropped, external overwrite succeeds!
    assert!(OpenOptions::new().write(true).open(&big_pdf).is_ok());
}

#[repr(C)]
#[derive(Default)]
struct PmcEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(process: isize, counters: *mut PmcEx, cb: u32) -> i32;
    fn GetGuiResources(hProcess: isize, uiFlags: u32) -> u32;
    fn GetProcessHandleCount(hProcess: isize, pdwHandleCount: *mut u32) -> i32;
}

fn process_stats() -> (usize, u32, u32) {
    let proc = unsafe { GetCurrentProcess() };
    let mut pmc = PmcEx { cb: std::mem::size_of::<PmcEx>() as u32, ..Default::default() };
    unsafe { K32GetProcessMemoryInfo(proc, &mut pmc, pmc.cb) };
    let gdi = unsafe { GetGuiResources(proc, 0) };
    let mut handles = 0u32;
    unsafe { GetProcessHandleCount(proc, &mut handles) };
    (pmc.private_usage, gdi, handles)
}

#[test]
fn part_c_repeat_open_close_200x_no_leaks() {
    let dir = TempDir::new("leak_200x");
    let p_pdf = dir.path("a.pdf");
    let p_png = dir.path("a.png");
    let p_txt = dir.path("a.txt");
    let p_md = dir.path("a.md");
    let p_epub = dir.path("a.epub");

    fs::write(&p_pdf, build_pdf_with_pages(2)).unwrap();
    fs::write(&p_png, build_valid_png_bytes(128, 128)).unwrap();
    fs::write(&p_txt, "Line one\nLine two\n").unwrap();
    fs::write(&p_md, "# Title\n\nParagraph with **bold**.\n").unwrap();
    fs::write(&p_epub, build_valid_epub_bytes()).unwrap();

    let paths = [&p_pdf, &p_png, &p_txt, &p_md, &p_epub];
    // Warm up one-time DirectWrite / font / subsystem singletons cleanly before baseline capture.
    for p in paths {
        let _ = exercise_open(p);
    }
    let (ws0, gdi0, hnd0) = process_stats();
    #[cfg(feature = "memstats")]
    let snap0 = crate::memstats::sample();

    for _ in 0..200 {
        for p in paths {
            exercise_open(p).unwrap();
        }
    }

    let (ws1, gdi1, hnd1) = process_stats();
    #[cfg(feature = "memstats")]
    {
        let snap1 = crate::memstats::sample();
        println!(
            "LEAK_CHECK_MEMSTATS: heap {} -> {} B (delta {} B) | private_ws {} -> {} KB | gdi {} -> {} | handles {} -> {}",
            snap0.live_heap,
            snap1.live_heap,
            snap1.live_heap as isize - snap0.live_heap as isize,
            snap0.private_ws / 1024,
            snap1.private_ws / 1024,
            snap0.gdi_objects,
            snap1.gdi_objects,
            hnd0,
            hnd1
        );
    }
    println!(
        "LEAK_CHECK: private_usage {} -> {} KB | gdi {} -> {} | handles {} -> {}",
        ws0 / 1024,
        ws1 / 1024,
        gdi0,
        gdi1,
        hnd0,
        hnd1
    );
    assert_eq!(gdi1, gdi0, "GDI objects leaked: {gdi0} -> {gdi1}");
    assert!(hnd1 <= hnd0 + 4, "Process handles leaked: {hnd0} -> {hnd1}");
    assert!(ws1 <= ws0 + 8 * 1024 * 1024, "Private WS grew unreasonably: {ws0} -> {ws1}");
}
