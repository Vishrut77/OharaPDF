<p align="center">
  <img src="oharapdf_icon.png" alt="OharaPDF Icon" width="96" />
</p>

<h1 align="center">OharaPDF</h1>

<p align="center">
  <strong>A fast, minimal, free and open-source document reader for Windows built in Rust (~12 MB RAM).</strong>
</p>

<p align="center">
  <a href="https://vishrut77.github.io/OharaPDF/"><strong>Website</strong></a> ·
  <a href="https://github.com/Vishrut77/OharaPDF/releases/latest"><strong>Download Latest Release</strong></a> ·
  <a href="LICENSE"><strong>BSD 2-Clause License</strong></a> ·
  <a href="https://github.com/Vishrut77/OharaPDF/issues"><strong>Report a Bug</strong></a>
</p>

---

SumatraPDF proved a document reader doesn't need 300+ MB of RAM to be great. **OharaPDF** was built to push that idea further — keeping the ~12 MB footprint and instant speed, while adding full PDF annotations, dark/light/sepia themes, modern UI, e-books, comics, and next-gen image formats (`JXL`, `HEIC`).

## Why OharaPDF?

Modern PDF readers are often bloated, slow to launch, and eat hundreds of megabytes of RAM just to display a single page. Lightweight readers like SumatraPDF are blazingly fast, but lack built-in PDF annotation tools and modern UI touches.

OharaPDF was built to bridge that gap: **instant startup, ~12 MB idle RAM, and 0% idle CPU** while still giving you tabs, highlights, notes, e-books, comics, `JXL`/`HEIC` images, and dark/light themes in one tiny Rust binary.

## Why the Name *Ohara*?

When looking for a name that felt right for a fast, minimalist reader for books and documents, we landed on **Ohara** a tribute to the legendary **Library of Ohara** and its **Tree of Knowledge** (from *One Piece*).

Ohara stood for a simple idea: every book, paper, and story deserves to be preserved and read freely. That same spirit inspired the custom OharaPDF logo and per-extension icons each one carries the **Tree of Knowledge** on a document page.

## Supported Formats & Custom Icons

<p align="center">
  <img src="oharapdf_icon.png" alt="PDF" width="44" /> &nbsp;&nbsp;
  <img src="icons/epub.png" alt="EPUB" width="44" /> &nbsp;&nbsp;
  <img src="icons/mobi.png" alt="MOBI" width="44" /> &nbsp;&nbsp;
  <img src="icons/cbz.png" alt="CBZ" width="44" /> &nbsp;&nbsp;
  <img src="icons/xps.png" alt="XPS" width="44" /> &nbsp;&nbsp;
  <img src="icons/jxl.png" alt="JXL" width="44" /> &nbsp;&nbsp;
  <img src="icons/heic.png" alt="HEIC" width="44" />
</p>
<p align="center">
  <code>.pdf</code> &nbsp;&nbsp; <code>.epub</code> &nbsp;&nbsp; <code>.mobi</code> &nbsp;&nbsp; <code>.cbz</code> &nbsp;&nbsp; <code>.xps</code> &nbsp;&nbsp; <code>.jxl</code> &nbsp;&nbsp; <code>.heic</code>
</p>

| Category | Formats |
| :--- | :--- |
| **Documents** | `.pdf`, `.xps`, `.oxps` |
| **E-books & Comics** | `.epub`, `.mobi`, `.prc`, `.azw`, `.cbz` |
| **Modern Images** | `.jxl` (JPEG XL, pure Rust), `.heic`, `.heif` (`libheif`) |
| **Standard Images** | `.png`, `.jpg`, `.jpeg`, `.jfif`, `.gif`, `.bmp`, `.webp`, `.tif`, `.tiff`, `.ico` |
| **Text & Markdown** | `.txt`, `.log`, `.nfo`, `.md`, `.markdown` *(keep standard Windows icons)* |

---

## Memory & Performance

| Metric | OharaPDF | SumatraPDF |
| :--- | :--- | :--- |
| **Idle / Top of PDF (100% zoom, 1920×1009)** | **~12 MB RAM** | ~13–15 MB RAM |
| **Idle CPU usage** | **0%** (`ControlFlow::Wait`) | 0% |
| **Memory-mapped PDFs (`DRIVE_FIXED`)** | Yes (zero raw-byte RAM copy) | Yes |
| **USB / Network drives** | Safely buffered in RAM (no crash on unplug) | Memory-mapped |
| **Release binary size** | **~13 MB** (`OharaPDF.exe`) | ~14 MB |

> OharaPDF keeps memory usage minimal by dropping idle render-worker document handles, freeing idle band/overlay buffers, and using a tight viewport cache with a lightweight preview fallback.

---

## Key Features

- **Clean borderless window:** Merged top bar (`[Logo] [≡ Menu] [Tabs] [draggable area] [─] [□] [×]`) with edge and corner drag resizing.
- **UI & Page Themes:** Switch between **Dark** (default) and **Light** UI chrome (`≡ Menu → View → UI theme ▸`) and **Normal / Dark / Sepia** page reading modes (`≡ Menu → View → Page theme ▸`, with checkmark indicator).
- **Crisp text rendering:** DirectWrite/GDI `CLEARTYPE_QUALITY` text with gamma-softened blending.
- **Full PDF annotations:** Highlight, Underline, Squiggly, Strikeout, Freehand Pen, Sticky Notes, right-click **`Highlight ▸`** + **`Custom color...`**, clean color replacement (no stacking duplicates), Undo/Redo, and in-place PDF saving.
- **Fast navigation:** Continuous scroll, Single page, Book view, Rotation, Thumbnail Page grid, Split view (side by side), Bookmarks & Favourites sidebar, Find (`Ctrl+F`), and Web Search (`Ctrl+Shift+B`).
- **Self-drawn dark modals:** Instant, non-blocking in-app dialogs for first-run default-reader setup and error messages.
- **Built-in User Guide:** Open `OharaPDF-User-Guide.pdf` anytime from **`≡ Menu → Manual`**.
- **Update check:** Click **Check for updates** in **`≡ Menu → Settings`** to open the latest GitHub Release.
- **Customizable shortcuts:** Rebind any key combination via **`≡ Menu → Keyboard shortcuts...`**.

---

## Common Keyboard Shortcuts

| Action | Shortcut | Action | Shortcut |
| :--- | :--- | :--- | :--- |
| Open file | `Ctrl+O` | Find in document | `Ctrl+F` |
| Save annotations | `Ctrl+S` | Search selected text online | `Ctrl+Shift+B` |
| Print | `Ctrl+P` | Add sticky note | `Ctrl+Shift+N` |
| Copy selected text | `Ctrl+C` | Undo / Redo | `Ctrl+Z` / `Ctrl+Y` |
| Reload from disk | `F5` | Zoom in / out | `Ctrl` + Scroll |
| Previous / Next page | `←` / `→` or `PgUp` / `PgDn` | Close active tab | Middle-click tab or `×` |

---

## Installation

1. Download **`OharaPDF-Setup.exe`** from the [**Latest Release**](https://github.com/Vishrut77/OharaPDF/releases/latest).
2. Run the installer — it installs `OharaPDF.exe`, the 3 `libheif` DLLs (`heif.dll`, `libde265.dll`, `libx265.dll`), and `OharaPDF-User-Guide.pdf`, and registers custom per-extension icons.
3. On first launch, OharaPDF asks if you'd like to set it as your default reader (opens **Windows Settings → Apps → Default apps**).

---

## Building from Source

### Requirements
- Windows 10 / 11 with Rust (MSVC toolchain)
- [`vcpkg`](https://github.com/microsoft/vcpkg) with `libheif:x64-windows` installed (detected via `VCPKG_ROOT`, sibling `..\vcpkg`, or `D:\Experiments\vcpkg`) for `.heic` / `.heif` decoding
- [Inno Setup 6](https://jrsoftware.org/isinfo.php) *(optional, for compiling `OharaPDF-Setup.exe`)*

### Commands

```powershell
# Build release binary (outputs target\release\OharaPDF.exe)
cargo build --release

# Compile Windows installer (outputs dist\OharaPDF-Setup.exe)
ISCC.exe installer\OharaPDF.iss
```

---

## Credits & Third-Party Licenses

OharaPDF is built with these open-source libraries:

- **[hayro](https://crates.io/crates/hayro)** — Pure-Rust PDF rendering (`MIT` / `Apache-2.0`)
- **[winit](https://crates.io/crates/winit)** — Cross-platform windowing (`Apache-2.0`)
- **[image](https://crates.io/crates/image)** — Standard image decoding (`MIT` / `Apache-2.0`)
- **[jxl-oxide](https://crates.io/crates/jxl-oxide)** — Pure-Rust JPEG XL decoding (`MIT` / `Apache-2.0`)
- **[mobi](https://crates.io/crates/mobi)** — MOBI e-book parsing (`MIT`)
- **[pulldown-cmark](https://crates.io/crates/pulldown-cmark)** — Markdown parsing (`MIT`)
- **[memmap2](https://crates.io/crates/memmap2)** — Memory-mapped file I/O (`MIT` / `Apache-2.0`)
- **[libheif](https://github.com/strukturag/libheif)** (`LGPL-3.0`), **[libde265](https://github.com/strukturag/libde265)** (`LGPL-3.0`), & **[x265](https://www.videolan.org/developers/x265.html)** (`GPL-2.0-or-later`) — HEIC / HEIF decoding

---

## License

OharaPDF is licensed under the **[BSD 2-Clause License](LICENSE)**.

*OharaPDF is an independent project. The name is a small tribute to the library of Ohara and its Tree of Knowledge.*
