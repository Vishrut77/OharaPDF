<p align="center">
  <img src="oharapdf_icon.png" alt="OharaPDF Icon" width="96" />
</p>

<h1 align="center">OharaPDF</h1>

A fast, minimal, ultra-low-memory document reader for Windows written in Rust — built to rival SumatraPDF in speed and memory usage while adding modern PDF annotations, tabs, e-books, comics, and image formats.

---

## Memory Comparison: OharaPDF vs SumatraPDF

| Scenario | OharaPDF | SumatraPDF |
|---|---|---|
| **Idle / Top of PDF (100% zoom, 1920×1009)** | **~12 MB** | ~13–15 MB |
| **Memory-mapped PDFs (`DRIVE_FIXED`)** | Yes (zero raw-byte RAM copy) | Yes |
| **USB / Network drives** | Safely buffered in RAM (no crash on unplug) | Memory-mapped |
| **Idle CPU usage** | **0%** (`ControlFlow::Wait`) | 0% |
| **Release binary size** | **~12.5 MB** (`OharaPDF.exe`) | ~14 MB |

> OharaPDF achieves low memory by dropping idle render-worker document handles, freeing idle band/overlay buffers, and using a tight viewport cache with a small preview fallback.

---

## Key Features

- **Single merged top bar:** `[OharaPDF Logo] [≡ Menu] [Tabs] [draggable space] [─] [□] [×]`
- **UI & Page Themes:** Switch between **Dark** (default) and **Light** UI chrome (`≡ Menu → View → UI theme ▸`) and **Normal / Dark / Sepia** page reading modes (`≡ Menu → View → Page theme ▸`).
- **Crisp, smooth fonts:** DirectWrite/GDI `CLEARTYPE_QUALITY` rendering with gamma-softened blending.
- **Full PDF Annotations:** One-click Highlight, Underline, Squiggly, Strikeout, Freehand Pen, Sticky Notes, overlapping color replacement (no stacking duplicates!), right-click **`Highlight ▸`** + **`Custom color...`**, Undo/Redo, and in-place PDF saving.
- **Multi-format support:**
  - **Documents:** `.pdf`, `.xps`, `.oxps`
  - **E-books & Comics:** `.epub`, `.mobi`, `.prc`, `.azw`, `.cbz`
  - **Modern Images:** `.jxl` (JPEG XL, pure Rust), `.heic`, `.heif` (`libheif`)
  - **Standard Images:** `.png`, `.jpg`, `.jpeg`, `.jfif`, `.gif`, `.bmp`, `.webp`, `.tif`, `.tiff`, `.ico`
  - **Text & Markdown:** `.txt`, `.log`, `.nfo`, `.md`, `.markdown`
- **Custom per-extension icons:** Embedded icons for `.pdf`, `.epub`, `.mobi`, `.cbz`, `.xps`, `.jxl`, and `.heic` (editable `.txt` and `.md` keep their normal Windows icons).

<p align="center">
  <img src="oharapdf_icon.png" alt="PDF" width="40" /> &nbsp;&nbsp;
  <img src="icons/epub.png" alt="EPUB" width="40" /> &nbsp;&nbsp;
  <img src="icons/mobi.png" alt="MOBI" width="40" /> &nbsp;&nbsp;
  <img src="icons/cbz.png" alt="CBZ" width="40" /> &nbsp;&nbsp;
  <img src="icons/xps.png" alt="XPS" width="40" /> &nbsp;&nbsp;
  <img src="icons/jxl.png" alt="JXL" width="40" /> &nbsp;&nbsp;
  <img src="icons/heic.png" alt="HEIC" width="40" />
</p>
<p align="center">
  <code>.pdf</code> &nbsp;&nbsp; <code>.epub</code> &nbsp;&nbsp; <code>.mobi</code> &nbsp;&nbsp; <code>.cbz</code> &nbsp;&nbsp; <code>.xps</code> &nbsp;&nbsp; <code>.jxl</code> &nbsp;&nbsp; <code>.heic</code>
</p>
- **Navigation & Reading:** Continuous scroll, Single page, Book view, Rotation, Thumbnail Page grid, Split view (side by side), Bookmarks & Favourites sidebar, Find in document (`Ctrl+F`), and Web Search (`Ctrl+Shift+B`).
- **Editable shortcuts:** Every key binding can be customized via `≡ Menu → Keyboard shortcuts...`.

---

## Downloads & Docs

- **Installer:** `dist/OharaPDF-Setup.exe`
- **Portable:** `dist/OharaPDF-portable.zip` (includes `heif.dll`, `libde265.dll`, `libx265.dll`)
- **User Manual:** [USER_MANUAL.md](USER_MANUAL.md) | `dist/OharaPDF-User-Guide.pdf`

---

## Building from Source

```powershell
# Build release executable
cargo build --manifest-path pdf_spike\Cargo.toml --release --bin OharaPDF

# Compile Windows installer (requires Inno Setup 6)
iscc installer\OharaPDF.iss
```

### Requirements
- Rust (MSVC toolchain) on Windows 10/11
- `vcpkg` with `libheif:x64-windows` installed at `D:\vcpkg` (for `.heic`/`.heif` support)
- Inno Setup 6 (optional, for compiling `OharaPDF-Setup.exe`)


---

## Credits & Licenses

OharaPDF is built with these open-source libraries:

- **[hayro](https://crates.io/crates/hayro)** — Pure-Rust PDF rendering (`MIT` / `Apache-2.0`)
- **[winit](https://crates.io/crates/winit)** — Cross-platform windowing (`Apache-2.0`)
- **[image](https://crates.io/crates/image)** — Standard image decoding (`MIT` / `Apache-2.0`)
- **[jxl-oxide](https://crates.io/crates/jxl-oxide)** — Pure-Rust JPEG XL decoding (`MIT` / `Apache-2.0`)
- **[mobi](https://crates.io/crates/mobi)** — MOBI e-book parsing (`MIT`)
- **[pulldown-cmark](https://crates.io/crates/pulldown-cmark)** — Markdown parsing (`MIT`)
- **[memmap2](https://crates.io/crates/memmap2)** — Memory-mapped file I/O (`MIT` / `Apache-2.0`)
- **[libheif](https://github.com/strukturag/libheif)** (`LGPL-3.0`), **[libde265](https://github.com/strukturag/libde265)** (`LGPL-3.0`), & **[x265](https://www.videolan.org/developers/x265.html)** (`GPL-2.0-or-later`) — HEIC / HEIF decoding

*OharaPDF is an independent project. The name is a small tribute to the library of Ohara and its Tree of Knowledge.*