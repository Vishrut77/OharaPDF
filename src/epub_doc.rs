use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::document::{Bitmap, Document, LinkTarget, PageText, SearchDocFactory, TextBox, rotated_size};
use crate::epub::{self, EpubPackage, TocItem};
use crate::flow_layout::{
    A4_HEIGHT_PT, A4_WIDTH_PT, Block, BlockIndent, Inline, MARGIN_PT, TextViewSettings,
};
use crate::flow_md::{self, LaidBlocks, LinkHitBox, MdPage};
use crate::image_doc;
use crate::outline::OutlineItem;
use crate::xhtml;
use crate::zip_read::ZipArchive;

pub const MAX_CHAPTER_CACHE: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpubPageIndex {
    pub chapter_idx: u16,
    pub chapter_local_page: u16,
    pub start_char: u32,
    pub end_char: u32,
}

#[derive(Clone, Debug)]
struct FlatTocEntry {
    title: String,
    page: Option<usize>,
    y_pt: Option<f32>,
    children_idx: Vec<usize>,
}

struct CachedChapter {
    chapter_idx: usize,
    blocks: Vec<Block>,
    laid: LaidBlocks,
    link_boxes: HashMap<usize, Vec<LinkHitBox>>,
    stamp: u64,
}

/// Bounded 3-chapter LRU cache keeping parsed chapter blocks for only current & neighboring chapters.
pub struct ChapterCache {
    capacity: usize,
    tick: u64,
    items: Vec<CachedChapter>,
}

impl ChapterCache {
    pub fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), tick: 0, items: Vec::new() }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[cfg(test)]
    pub fn cached_chapters(&self) -> Vec<usize> {
        self.items.iter().map(|c| c.chapter_idx).collect()
    }

    fn get_mut(&mut self, chapter_idx: usize) -> Option<&mut CachedChapter> {
        self.tick += 1;
        let pos = self.items.iter().position(|c| c.chapter_idx == chapter_idx)?;
        self.items[pos].stamp = self.tick;
        Some(&mut self.items[pos])
    }

    fn insert(&mut self, chapter_idx: usize, blocks: Vec<Block>, laid: LaidBlocks) -> &mut CachedChapter {
        if let Some(pos) = self.items.iter().position(|c| c.chapter_idx == chapter_idx) {
            self.items.remove(pos);
        } else if self.items.len() >= self.capacity {
            if let Some((evict_idx, _)) = self.items.iter().enumerate().min_by_key(|(_, c)| c.stamp) {
                self.items.remove(evict_idx);
            }
        }
        self.tick += 1;
        self.items.push(CachedChapter {
            chapter_idx,
            blocks,
            laid,
            link_boxes: HashMap::new(),
            stamp: self.tick,
        });
        let last = self.items.len() - 1;
        &mut self.items[last]
    }
}

struct EpubIndex {
    pages: Vec<EpubPageIndex>,
    chapter_first_page: Vec<usize>,
    anchors: HashMap<(usize, String), (usize, f32)>,
    flat_toc: Vec<FlatTocEntry>,
    root_toc: Vec<usize>,
}

struct EpubCore {
    zip: Arc<ZipArchive>,
    pkg: EpubPackage,
    href_to_chapter: HashMap<String, usize>,
    settings: TextViewSettings,
    index: RwLock<EpubIndex>,
    bg_cancel: AtomicBool,
}

/// Memory-friendly EPUB document holding compressed ZIP bytes, page/TOC index, and a 3-chapter LRU cache.
pub struct EpubDocument {
    core: Arc<EpubCore>,
    cache: Mutex<ChapterCache>,
}

impl Drop for EpubDocument {
    fn drop(&mut self) {
        self.core.bg_cancel.store(true, Ordering::Release);
    }
}

impl EpubDocument {
    /// Open and paginate an EPUB file synchronously.
    #[allow(dead_code)]
    pub fn open(path: &Path, settings: TextViewSettings) -> Result<Self, String> {
        let cancel = AtomicBool::new(false);
        Self::open_with_progress(path, settings, &cancel, &mut |_| {})
    }

    /// Open and paginate an EPUB file, reporting chapter progress and respecting cancellation.
    pub fn open_with_progress(
        path: &Path,
        settings: TextViewSettings,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u8),
    ) -> Result<Self, String> {
        let zip = Arc::new(ZipArchive::open(path)?);
        let pkg = epub::load_epub_package(&zip)?;
        build_epub_doc(zip, pkg, settings, MAX_CHAPTER_CACHE, cancel, on_progress)
    }

    pub(crate) fn open_bytes(bytes: Vec<u8>, settings: TextViewSettings) -> Result<Self, String> {
        let zip = Arc::new(ZipArchive::from_bytes(bytes)?);
        let pkg = epub::load_epub_package(&zip)?;
        let cancel = AtomicBool::new(false);
        build_epub_doc(zip, pkg, settings, MAX_CHAPTER_CACHE, &cancel, &mut |_| {})
    }

    /// Re-paginate already-loaded EPUB archive without re-reading the file from disk.
    pub fn repaginate(&self, settings: TextViewSettings) -> Result<Self, String> {
        let cancel = AtomicBool::new(false);
        build_epub_doc(
            Arc::clone(&self.core.zip),
            self.core.pkg.clone(),
            settings,
            MAX_CHAPTER_CACHE,
            &cancel,
            &mut |_| {},
        )
    }

    fn with_chapter<T>(&self, ch_idx: usize, f: impl FnOnce(&mut CachedChapter) -> Result<T, String>) -> Result<T, String> {
        {
            let mut guard = self.cache.lock().map_err(|_| "Chapter cache lock poisoned.".to_string())?;
            if let Some(entry) = guard.get_mut(ch_idx) {
                return f(entry);
            }
        }
        let (blocks, laid) = load_and_layout_chapter(&self.core.zip, &self.core.pkg.spine[ch_idx], self.core.settings)?;
        let mut guard = self.cache.lock().map_err(|_| "Chapter cache lock poisoned.".to_string())?;
        let entry = guard.insert(ch_idx, blocks, laid);
        f(entry)
    }

    fn render_unrotated_region(&self, page: usize, zoom: f32, rx: u32, ry: u32, w: u32, h: u32) -> Result<Bitmap, String> {
        let p = self
            .core
            .index
            .read()
            .map_err(|_| "EPUB index lock poisoned.".to_string())?
            .pages
            .get(page)
            .copied()
            .ok_or_else(|| "Page index out of range.".to_string())?;
        let ch_idx = p.chapter_idx as usize;
        let local_pg = p.chapter_local_page as usize;
        let zip = &self.core.zip;
        let settings = self.core.settings;
        self.with_chapter(ch_idx, |ch| {
            let page_meta = ch.laid.pages.get(local_pg).ok_or_else(|| "Chapter page out of range.".to_string())?;
            flow_md::render_page_slice(
                &ch.blocks,
                &ch.laid.frags,
                page_meta,
                settings,
                zoom,
                rx,
                ry,
                w,
                h,
                &|entry| zip.read_entry(entry).ok(),
            )
        })
    }

    fn render_rotated_region(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
        rx: u32,
        ry: u32,
        rw: u32,
        rh: u32,
    ) -> Result<Bitmap, String> {
        let pw_px = (A4_WIDTH_PT * zoom).round().max(1.0) as u32;
        let ph_px = (A4_HEIGHT_PT * zoom).round().max(1.0) as u32;
        let (ux0, uy0, uw, uh) = unrotated_subrect(pw_px, ph_px, rotation, rx, ry, rw, rh);
        let src = self.render_unrotated_region(page, zoom, ux0, uy0, uw, uh)?;
        let byte_len = crate::safe_alloc::checked_bitmap_len(rw, rh, 4, "EPUB rotated bitmap")?;
        let mut out = crate::safe_alloc::try_bytes_zeroed(byte_len, "EPUB rotated bitmap")?;
        out.fill(255);
        for dy in 0..rh {
            let gy = ry + dy;
            for dx in 0..rw {
                let gx = rx + dx;
                let (ux, uy) = unrotate_pixel(pw_px, ph_px, rotation, gx, gy);
                if ux >= ux0 && ux < ux0 + uw && uy >= uy0 && uy < uy0 + uh {
                    let s_off = ((uy - uy0) * uw + (ux - ux0)) as usize * 4;
                    let d_off = (dy * rw + dx) as usize * 4;
                    out[d_off..d_off + 4].copy_from_slice(&src.pixels[s_off..s_off + 4]);
                }
            }
        }
        Ok(Bitmap { width: rw, height: rh, pixels: out })
    }

    fn hit_href_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<(usize, String, TextBox)> {
        let p = self.core.index.read().ok()?.pages.get(page).copied()?;
        let ch_idx = p.chapter_idx as usize;
        let local_pg = p.chapter_local_page as usize;
        let settings = self.core.settings;
        self.with_chapter(ch_idx, |ch| {
            if !ch.link_boxes.contains_key(&local_pg) {
                let Some(pm) = ch.laid.pages.get(local_pg) else { return Ok(None) };
                let boxes = flow_md::extract_page_slice_links(&ch.blocks, &ch.laid.frags, pm, settings)?;
                ch.link_boxes.insert(local_pg, boxes);
            }
            let boxes = ch.link_boxes.get(&local_pg).map_or(&[][..], Vec::as_slice);
            let found = boxes.iter().find(|h| {
                x_pt >= h.rect.x
                    && x_pt <= h.rect.x + h.rect.width
                    && y_pt >= h.rect.y
                    && y_pt <= h.rect.y + h.rect.height
            });
            Ok(found.map(|h| (ch_idx, h.href.clone(), h.rect)))
        })
        .ok()
        .flatten()
    }
}

impl Document for EpubDocument {
    fn page_count(&self) -> usize {
        self.core.index.read().map_or(0, |idx| idx.pages.len())
    }

    fn supports_text(&self) -> bool {
        true
    }

    fn supports_annotations(&self) -> bool {
        false
    }

    fn text_settings(&self) -> Option<TextViewSettings> {
        Some(self.core.settings)
    }

    fn display_title(&self) -> Option<&str> {
        (!self.core.pkg.metadata.title.is_empty()).then_some(self.core.pkg.metadata.title.as_str())
    }

    fn is_epub(&self) -> bool {
        true
    }

    fn page_start_char(&self, page: usize) -> Option<u32> {
        self.core.index.read().ok()?.pages.get(page).map(|p| p.start_char)
    }

    fn char_offset_at(&self, page: usize, offset_pt: f32) -> Option<u32> {
        self.page_pos_at(page, offset_pt).map(|(_, off)| off)
    }

    fn page_for_char(&self, char_offset: u32) -> Option<(usize, f32)> {
        self.page_for_pos(0, char_offset)
    }

    fn page_pos_at(&self, page: usize, offset_pt: f32) -> Option<(u16, u32)> {
        let p = self.core.index.read().ok()?.pages.get(page).copied()?;
        let ch_idx = p.chapter_idx as usize;
        let local_pg = p.chapter_local_page as usize;
        let off = self
            .with_chapter(ch_idx, |ch| {
                let target_y = MARGIN_PT + offset_pt.max(0.0);
                let Some(pm) = ch.laid.pages.get(local_pg) else { return Ok(p.start_char) };
                let s = pm.first_frag as usize;
                let e = s + pm.frag_count as usize;
                let char_off = ch.laid.frags[s..e]
                    .iter()
                    .find(|f| f.y_pt + f.h_pt * 0.5 >= target_y)
                    .or_else(|| ch.laid.frags[s..e].first())
                    .map_or(p.start_char, |f| f.char_start);
                Ok(char_off)
            })
            .unwrap_or(p.start_char);
        Some((p.chapter_idx, off))
    }

    fn page_for_pos(&self, chapter: u16, char_offset: u32) -> Option<(usize, f32)> {
        let ch_idx = chapter as usize;
        let (pg, local_pg) = {
            let idx = self.core.index.read().ok()?;
            if idx.pages.is_empty() {
                return Some((0, 0.0));
            }
            let first_pg = idx.chapter_first_page.get(ch_idx).copied().unwrap_or(0);
            let mut pg = first_pg;
            for (i, p) in idx.pages.iter().enumerate().skip(first_pg) {
                if p.chapter_idx != chapter {
                    break;
                }
                pg = i;
                if p.end_char > char_offset {
                    break;
                }
            }
            (pg, idx.pages.get(pg).map_or(0, |p| p.chapter_local_page as usize))
        };
        let y_pt = self
            .with_chapter(ch_idx, |ch| {
                let Some(pm) = ch.laid.pages.get(local_pg) else { return Ok(0.0) };
                let s = pm.first_frag as usize;
                let e = s + pm.frag_count as usize;
                let slice = &ch.laid.frags[s..e];
                let pos = slice.partition_point(|f| f.char_start <= char_offset).saturating_sub(1);
                Ok(slice.get(pos).map_or(0.0, |f| (f.y_pt - MARGIN_PT).max(0.0)))
            })
            .unwrap_or(0.0);
        Some((pg, y_pt))
    }

    fn repaginate_doc(&self, settings: TextViewSettings) -> Result<Option<Box<dyn Document>>, String> {
        Ok(Some(Box::new(self.repaginate(settings)?)))
    }

    fn has_outline(&self) -> bool {
        self.core.index.read().is_ok_and(|idx| !idx.root_toc.is_empty())
    }

    fn outline_children(&self, parent_first: Option<(u32, i32)>, depth: u16) -> Vec<OutlineItem> {
        let Ok(index) = self.core.index.read() else { return Vec::new() };
        let indices: &[usize] = match parent_first {
            None => &index.root_toc,
            Some((id, _)) => match id.checked_sub(1).and_then(|i| index.flat_toc.get(i as usize)) {
                Some(n) => &n.children_idx,
                None => &[],
            },
        };
        indices
            .iter()
            .map(|&idx| {
                let node = &index.flat_toc[idx];
                OutlineItem {
                    title: node.title.clone(),
                    page: node.page,
                    dest_y_pt: node.y_pt,
                    first_child: (!node.children_idx.is_empty()).then_some((idx as u32 + 1, -1)),
                    depth,
                    expanded: false,
                }
            })
            .collect()
    }

    fn outline_heading_for_page(&self, page: usize) -> Option<String> {
        let index = self.core.index.read().ok()?;
        let mut best: Option<&str> = None;
        for entry in &index.flat_toc {
            if entry.page.is_some_and(|pg| pg <= page) {
                best = Some(entry.title.as_str());
            }
        }
        best.map(str::to_string)
    }

    fn link_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<LinkTarget> {
        let (ch_idx, href, _) = self.hit_href_at(page, x_pt, y_pt)?;
        let base_href = &self.core.pkg.spine[ch_idx].href;
        match xhtml::resolve_zip_href(base_href, &href) {
            xhtml::HrefTarget::External(url) => Some(LinkTarget::Url(url)),
            xhtml::HrefTarget::Fragment(frag) => {
                self.core
                    .index
                    .read()
                    .ok()?
                    .anchors
                    .get(&(ch_idx, frag))
                    .map(|&(pg, y)| LinkTarget::Internal { page: pg, y_pt: y })
            }
            xhtml::HrefTarget::Zip { entry, fragment } => {
                let target_ch = *self.core.href_to_chapter.get(&entry)?;
                let index = self.core.index.read().ok()?;
                if let Some(frag) = fragment {
                    if let Some(&(pg, y)) = index.anchors.get(&(target_ch, frag)) {
                        return Some(LinkTarget::Internal { page: pg, y_pt: y });
                    }
                }
                let pg = *index.chapter_first_page.get(target_ch)?;
                Some(LinkTarget::Internal { page: pg, y_pt: 0.0 })
            }
            xhtml::HrefTarget::Blocked => None,
        }
    }

    fn link_hover_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<(String, TextBox)> {
        let (ch_idx, href, rect) = self.hit_href_at(page, x_pt, y_pt)?;
        let base_href = &self.core.pkg.spine[ch_idx].href;
        match xhtml::resolve_zip_href(base_href, &href) {
            xhtml::HrefTarget::External(u) => Some((u, rect)),
            xhtml::HrefTarget::Fragment(f) => Some((format!("#{f}"), rect)),
            xhtml::HrefTarget::Zip { entry, fragment } => {
                let label = match fragment {
                    Some(f) => format!("{entry}#{f}"),
                    None => entry,
                };
                Some((label, rect))
            }
            xhtml::HrefTarget::Blocked => Some((format!("Blocked link: {href}"), rect)),
        }
    }

    fn page_size(&self, _page: usize, rotation: u16) -> (f32, f32) {
        rotated_size(A4_WIDTH_PT, A4_HEIGHT_PT, rotation)
    }

    fn page_text(&self, page: usize) -> Result<PageText, String> {
        let p = self
            .core
            .index
            .read()
            .map_err(|_| "EPUB index lock poisoned.".to_string())?
            .pages
            .get(page)
            .copied()
            .ok_or_else(|| "Page index out of range.".to_string())?;
        let ch_idx = p.chapter_idx as usize;
        let local_pg = p.chapter_local_page as usize;
        let settings = self.core.settings;
        self.with_chapter(ch_idx, |ch| {
            let page_meta = ch.laid.pages.get(local_pg).ok_or_else(|| "Chapter page out of range.".to_string())?;
            flow_md::extract_page_slice_text(&ch.blocks, &ch.laid.frags, page_meta, settings)
        })
    }

    fn clone_search_doc(&self) -> Option<SearchDocFactory> {
        let core = Arc::clone(&self.core);
        Some(Box::new(move || {
            Ok(Box::new(EpubDocument {
                core,
                cache: Mutex::new(ChapterCache::new(1)),
            }))
        }))
    }

    fn render_page(&self, page: usize, zoom: f32, rotation: u16) -> Result<Bitmap, String> {
        let (bw, bh) = self.page_size(page, rotation);
        let w = ((bw * zoom).round() as u32).max(1);
        let h = ((bh * zoom).round() as u32).max(1);
        self.render_region(page, zoom, rotation, 0, 0, w, h, &[])
    }

    fn render_region(
        &self,
        page: usize,
        zoom: f32,
        rotation: u16,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        _skip_annotations: &[(u32, i32)],
    ) -> Result<Bitmap, String> {
        if width == 0 || height == 0 {
            return Err("Region size must be non-zero.".to_string());
        }
        if rotation % 360 == 0 {
            self.render_unrotated_region(page, zoom, x, y, width, height)
        } else {
            self.render_rotated_region(page, zoom, rotation, x, y, width, height)
        }
    }
}

fn build_epub_doc(
    zip: Arc<ZipArchive>,
    pkg: EpubPackage,
    settings: TextViewSettings,
    cache_cap: usize,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(u8),
) -> Result<EpubDocument, String> {
    let n = pkg.spine.len().max(1);
    let mut href_to_chapter = HashMap::with_capacity(n);
    for (ch_idx, sp) in pkg.spine.iter().enumerate() {
        href_to_chapter.insert(sp.href.clone(), ch_idx);
    }

    // Lay out only the first 1-2 chapters synchronously so Page 1 (and cover) opens instantaneously (~30-50 ms).
    let initial_count = pkg.spine.len().min(2);
    let mut pages = Vec::new();
    let mut chapter_first_page = Vec::with_capacity(n);
    let mut anchors: HashMap<(usize, String), (usize, f32)> = HashMap::new();
    let mut cache = ChapterCache::new(cache_cap);

    for ch_idx in 0..initial_count {
        if cancel.load(Ordering::Relaxed) {
            return Err("Opening cancelled.".to_string());
        }
        let sp = &pkg.spine[ch_idx];
        let (blocks, laid, ch_anchors) = load_chapter_with_anchors(&zip, sp, settings)?;
        let first_global_pg = pages.len();
        chapter_first_page.push(first_global_pg);
        for (local_i, p) in laid.pages.iter().enumerate() {
            if local_i > u16::MAX as usize || ch_idx > u16::MAX as usize {
                return Err("EPUB exceeds maximum chapter/page index limit.".to_string());
            }
            if pages.len() >= crate::safe_alloc::MAX_PAGE_COUNT {
                return Err(format!("Document has more than {} pages.", crate::safe_alloc::MAX_PAGE_COUNT));
            }
            pages.push(EpubPageIndex {
                chapter_idx: ch_idx as u16,
                chapter_local_page: local_i as u16,
                start_char: p.start_char,
                end_char: p.end_char,
            });
        }
        for (frag_id, ch_off) in ch_anchors {
            let (local_pg, y_pt) = page_for_char_in_laid(&laid.pages, &laid.frags, ch_off);
            anchors.entry((ch_idx, frag_id)).or_insert((first_global_pg + local_pg, y_pt));
        }
        if ch_idx < cache_cap {
            cache.insert(ch_idx, blocks, laid);
        }
    }

    let (flat_toc, root_toc) = flatten_toc(&pkg.toc, &href_to_chapter, &chapter_first_page, &anchors);
    let core = Arc::new(EpubCore {
        zip,
        pkg,
        href_to_chapter,
        settings,
        index: RwLock::new(EpubIndex {
            pages,
            chapter_first_page,
            anchors,
            flat_toc,
            root_toc,
        }),
        bg_cancel: AtomicBool::new(false),
    });

    // Lay out remaining chapters in parallel on a background thread and publish them into `core.index`.
    if initial_count < core.pkg.spine.len() {
        let bg_core = Arc::clone(&core);
        let _ = std::thread::Builder::new()
            .name("epub-bg-layout".into())
            .spawn(move || {
                let remaining = bg_core.pkg.spine.len() - initial_count;
                let worker_count = std::thread::available_parallelism()
                    .map(|p| p.get().clamp(1, 6))
                    .unwrap_or(2)
                    .min(remaining);
                let chunk_size = remaining.div_ceil(worker_count);
                let slice_all = &bg_core.pkg.spine[initial_count..];
                let chunk_results: Vec<Result<Vec<(usize, LaidBlocks, Vec<(String, u32)>)>, String>> =
                    std::thread::scope(|scope| {
                        let handles: Vec<_> = slice_all
                            .chunks(chunk_size)
                            .enumerate()
                            .map(|(c_idx, slice)| {
                                let zip_ref = &bg_core.zip;
                                let cancel_ref = &bg_core.bg_cancel;
                                let settings = bg_core.settings;
                                let base_idx = initial_count + c_idx * chunk_size;
                                scope.spawn(move || {
                                    let mut local = Vec::with_capacity(slice.len());
                                    for (off, sp) in slice.iter().enumerate() {
                                        if cancel_ref.load(Ordering::Relaxed) {
                                            return Err("cancelled".to_string());
                                        }
                                        let ch_idx = base_idx + off;
                                        let (blocks, laid, ch_anchors) =
                                            load_chapter_with_anchors(zip_ref, sp, settings)?;
                                        let _ = blocks;
                                        local.push((ch_idx, laid, ch_anchors));
                                    }
                                    Ok(local)
                                })
                            })
                            .collect();
                        handles
                            .into_iter()
                            .map(|h| h.join().unwrap_or_else(|_| Err("bg panic".to_string())))
                            .collect()
                    });
                let mut flat = Vec::with_capacity(remaining);
                for r in chunk_results {
                    let Ok(items) = r else { return };
                    flat.extend(items);
                }
                flat.sort_by_key(|(idx, _, _)| *idx);

                if bg_core.bg_cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(mut idx) = bg_core.index.write() else { return };
                for (ch_idx, laid, ch_anchors) in flat {
                    let first_global_pg = idx.pages.len();
                    idx.chapter_first_page.push(first_global_pg);
                    for (local_i, p) in laid.pages.iter().enumerate() {
                        if local_i > u16::MAX as usize || ch_idx > u16::MAX as usize {
                            break;
                        }
                        if idx.pages.len() >= crate::safe_alloc::MAX_PAGE_COUNT {
                            break;
                        }
                        idx.pages.push(EpubPageIndex {
                            chapter_idx: ch_idx as u16,
                            chapter_local_page: local_i as u16,
                            start_char: p.start_char,
                            end_char: p.end_char,
                        });
                    }
                    for (frag_id, ch_off) in ch_anchors {
                        let (local_pg, y_pt) = page_for_char_in_laid(&laid.pages, &laid.frags, ch_off);
                        idx.anchors.entry((ch_idx, frag_id)).or_insert((first_global_pg + local_pg, y_pt));
                    }
                }
                let (flat_toc, root_toc) = flatten_toc(
                    &bg_core.pkg.toc,
                    &bg_core.href_to_chapter,
                    &idx.chapter_first_page,
                    &idx.anchors,
                );
                idx.flat_toc = flat_toc;
                idx.root_toc = root_toc;
            });
    }

    on_progress(100);
    Ok(EpubDocument {
        core,
        cache: Mutex::new(cache),
    })
}

fn load_and_layout_chapter(
    zip: &ZipArchive,
    sp: &epub::SpineItem,
    settings: TextViewSettings,
) -> Result<(Vec<Block>, LaidBlocks), String> {
    let cancel = AtomicBool::new(false);
    let (blocks, _ch_anchors) = parse_spine_blocks(zip, sp, settings)?;
    let laid = flow_md::paginate_blocks_layout(&blocks, settings, &cancel, &mut |_| {})?;
    Ok((blocks, laid))
}

fn load_chapter_with_anchors(
    zip: &ZipArchive,
    sp: &epub::SpineItem,
    settings: TextViewSettings,
) -> Result<(Vec<Block>, LaidBlocks, Vec<(String, u32)>), String> {
    let cancel = AtomicBool::new(false);
    let (blocks, ch_anchors) = parse_spine_blocks(zip, sp, settings)?;
    let laid = flow_md::paginate_blocks_layout(&blocks, settings, &cancel, &mut |_| {})?;
    Ok((blocks, laid, ch_anchors))
}

fn parse_spine_blocks(
    zip: &ZipArchive,
    sp: &epub::SpineItem,
    settings: TextViewSettings,
) -> Result<(Vec<Block>, Vec<(String, u32)>), String> {
    if sp.media_type.starts_with("image/") {
        let bytes = zip.read_entry(&sp.href)?;
        let (pw, ph) = image_doc::picture_dimensions_bytes(&bytes, Some(&sp.href)).unwrap_or((600, 800));
        let (w_pt, h_pt) = image_doc::size_to_points(pw, ph);
        let blk = Block::Image {
            src: sp.href.clone(),
            alt: String::new(),
            resolved_path: None,
            zip_entry: Some(sp.href.clone()),
            is_cover_page: true,
            width_pt: w_pt,
            height_pt: h_pt,
            error_note: None,
            indent: BlockIndent::default(),
            char_start: 0,
        };
        return Ok((vec![blk], Vec::new()));
    }
    let html = zip.read_entry_text(&sp.href)?;
    let parsed = xhtml::xhtml_to_chapter_blocks(&html, &sp.href, &|entry| zip.read_entry(entry), settings);
    let mut blocks = parsed.blocks;
    if blocks.is_empty() {
        blocks.push(Block::RichParagraph {
            inlines: vec![Inline::Text {
                text: " ".to_string(),
                style: crate::dwrite_text::TextRunStyle::body(settings.font_size_pt),
            }],
            indent: BlockIndent::default(),
            align: crate::dwrite_text::TextHAlign::Left,
            first_line_indent_pt: 0.0,
            margin_top_pt: 0.0,
            margin_bottom_pt: 0.0,
            page_break_before: false,
            page_break_after: false,
            char_start: 0,
        });
    }
    Ok((blocks, parsed.anchor_chars))
}

fn page_for_char_in_laid(pages: &[MdPage], frags: &[crate::flow_md::MdFragment], char_offset: u32) -> (usize, f32) {
    if pages.is_empty() {
        return (0, 0.0);
    }
    let idx = pages.partition_point(|p| p.end_char <= char_offset).min(pages.len() - 1);
    let pm = &pages[idx];
    let s = pm.first_frag as usize;
    let e = s + pm.frag_count as usize;
    let slice = &frags[s..e];
    let pos = slice.partition_point(|f| f.char_start <= char_offset).saturating_sub(1);
    let y_pt = slice.get(pos).map_or(0.0, |f| (f.y_pt - MARGIN_PT).max(0.0));
    (idx, y_pt)
}

fn flatten_toc(
    toc: &[TocItem],
    href_to_chapter: &HashMap<String, usize>,
    chapter_first_page: &[usize],
    anchors: &HashMap<(usize, String), (usize, f32)>,
) -> (Vec<FlatTocEntry>, Vec<usize>) {
    fn push_list(
        items: &[TocItem],
        href_to_chapter: &HashMap<String, usize>,
        chapter_first_page: &[usize],
        anchors: &HashMap<(usize, String), (usize, f32)>,
        flat: &mut Vec<FlatTocEntry>,
        depth: usize,
    ) -> Vec<usize> {
        if depth >= crate::safe_alloc::MAX_RECURSION_DEPTH {
            return Vec::new();
        }
        let mut ids = Vec::with_capacity(items.len());
        for it in items {
            if flat.len() >= 10_000 {
                break;
            }
            let mut page = None;
            let mut y_pt = None;
            if let Some(&ch) = href_to_chapter.get(&it.href) {
                if let Some(frag) = &it.fragment {
                    if let Some(&(pg, y)) = anchors.get(&(ch, frag.clone())) {
                        page = Some(pg);
                        y_pt = Some(y);
                    }
                }
                if page.is_none() {
                    page = chapter_first_page.get(ch).copied();
                    y_pt = Some(0.0);
                }
            }
            let idx = flat.len();
            flat.push(FlatTocEntry { title: it.title.clone(), page, y_pt, children_idx: Vec::new() });
            let ch_ids = push_list(&it.children, href_to_chapter, chapter_first_page, anchors, flat, depth + 1);
            flat[idx].children_idx = ch_ids;
            ids.push(idx);
        }
        ids
    }
    let mut flat = Vec::new();
    let roots = push_list(toc, href_to_chapter, chapter_first_page, anchors, &mut flat, 0);
    (flat, roots)
}

fn unrotate_pixel(pw_px: u32, ph_px: u32, rot: u16, gx: u32, gy: u32) -> (u32, u32) {
    match rot % 360 {
        90 => (gy, ph_px.saturating_sub(1).saturating_sub(gx)),
        180 => (pw_px.saturating_sub(1).saturating_sub(gx), ph_px.saturating_sub(1).saturating_sub(gy)),
        270 => (pw_px.saturating_sub(1).saturating_sub(gy), gx),
        _ => (gx, gy),
    }
}

fn unrotated_subrect(pw_px: u32, ph_px: u32, rot: u16, rx: u32, ry: u32, rw: u32, rh: u32) -> (u32, u32, u32, u32) {
    let corners = [(rx, ry), (rx + rw - 1, ry), (rx, ry + rh - 1), (rx + rw - 1, ry + rh - 1)];
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for (cx, cy) in corners {
        let (ux, uy) = unrotate_pixel(pw_px, ph_px, rot, cx, cy);
        min_x = min_x.min(ux);
        min_y = min_y.min(uy);
        max_x = max_x.max(ux);
        max_y = max_y.max(uy);
    }
    (min_x, min_y, (max_x - min_x + 1).max(1), (max_y - min_y + 1).max(1))
}

#[cfg(test)]
pub(crate) mod test_epub_builder {
    pub fn make_test_png() -> Vec<u8> {
        let img: image::ImageBuffer<image::Rgb<u8>, Vec<u8>> =
            image::ImageBuffer::from_fn(120, 80, |x, y| image::Rgb([(x * 2) as u8, (y * 3) as u8, 180]));
        let mut cur = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cur, image::ImageFormat::Png).unwrap();
        cur.into_inner()
    }

    pub fn make_test_epub3_bytes() -> Vec<u8> {
        let png = make_test_png();
        let container = r#"<?xml version="1.0"?><container version="1.0"><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
        let opf = r#"<?xml version="1.0"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Multilingual EPUB 3 Demo</dc:title>
    <dc:creator>pdf_spike</dc:creator>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="css" href="style.css" media-type="text/css"/>
    <item id="cover" href="cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="cimg" href="images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="cover"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#;
        let nav = r#"<html><body><nav epub:type="toc"><ol>
  <li><a href="cover.xhtml">Cover</a></li>
  <li><a href="ch1.xhtml">Chapter One</a><ol><li><a href="ch1.xhtml#sub">Sub Section</a></li></ol></li>
  <li><a href="ch2.xhtml">Chapter Two</a></li>
</ol></nav></body></html>"#;
        let css = "p.indent { text-indent: 1.5em; text-align: justify; } .center { text-align: center; } .blue { color: #0969da; }";
        let cover = r#"<html><body><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="images/cover.png" width="120" height="80"/></svg></body></html>"#;
        let ch1 = r##"<html><head><link rel="stylesheet" href="style.css"/></head><body>
<h1>Chapter One</h1>
<p class="indent">First chapter prose with हिन्दी में क्षत्रिय विद्यालय and ગુજરાતીમાં જ્ઞાન કૃષ્ણ plus a footnote link<a href="#fn1"><sup>1</sup></a> and <a href="ch2.xhtml#sec2">next chapter link</a>.</p>
<h2 id="sub">Sub Section</h2>
<img src="images/cover.png" alt="Inline chart"/>
<p id="fn1" class="blue">Footnote 1 details in readable blue contrast.</p>
</body></html>"##;
        let mut ch2 = String::from("<html><head><link rel=\"stylesheet\" href=\"style.css\"/></head><body><h1>Chapter Two</h1>");
        for i in 1..=25 {
            ch2.push_str(&format!("<p id=\"sec{i}\">Paragraph {i} of chapter two with enough English and unicode prose ગુજરાતી કૃષ્ણ to flow cleanly onto pages.</p>"));
        }
        ch2.push_str("</body></html>");

        crate::zip_read::test_zip_builder::build_zip(&[
            ("mimetype", b"application/epub+zip", false, false),
            ("META-INF/container.xml", container.as_bytes(), true, false),
            ("OEBPS/content.opf", opf.as_bytes(), true, false),
            ("OEBPS/nav.xhtml", nav.as_bytes(), true, false),
            ("OEBPS/style.css", css.as_bytes(), true, false),
            ("OEBPS/cover.xhtml", cover.as_bytes(), true, false),
            ("OEBPS/images/cover.png", &png, false, false),
            ("OEBPS/ch1.xhtml", ch1.as_bytes(), true, false),
            ("OEBPS/ch2.xhtml", ch2.as_bytes(), true, false),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::test_epub_builder::make_test_epub3_bytes;
    use crate::search;

    #[test]
    fn chapter_cache_evicts_lru_keeping_max_three_chapters() {
        let cancel = AtomicBool::new(false);
        let mut cache = ChapterCache::new(MAX_CHAPTER_CACHE);
        for c in 0..=2 {
            let laid = flow_md::paginate_blocks_layout(&[], TextViewSettings::epub_default(), &cancel, &mut |_| {}).unwrap();
            cache.insert(c, Vec::new(), laid);
        }
        assert_eq!(cache.len(), 3);
        assert!(cache.get_mut(0).is_some()); // touches chapter 0 so 1 is oldest
        let laid = flow_md::paginate_blocks_layout(&[], TextViewSettings::epub_default(), &cancel, &mut |_| {}).unwrap();
        cache.insert(3, Vec::new(), laid);
        let kept = cache.cached_chapters();
        assert_eq!(kept.len(), 3);
        assert!(kept.contains(&0) && !kept.contains(&1));
    }

    #[test]
    fn epub_doc_renders_cover_toc_links_search_and_chapter_positions() {
        let bytes = make_test_epub3_bytes();
        let doc = EpubDocument::open_bytes(bytes, TextViewSettings::epub_default()).unwrap();
        assert_eq!(doc.display_title(), Some("Multilingual EPUB 3 Demo"));
        assert!(doc.page_count() >= 3);
        assert!(doc.has_outline());
        let roots = doc.outline_children(None, 0);
        assert_eq!(roots.len(), 3);
        assert_eq!(roots[0].title, "Cover");
        assert_eq!(roots[0].page, Some(0));
        assert_eq!(roots[1].page, Some(1));
        assert_eq!(doc.outline_children(roots[1].first_child, 1)[0].title, "Sub Section");

        // Cover renders on page 0 and chapter 1 renders + finds Unicode on page 1.
        let bmp0 = doc.render_region(0, 96.0 / 72.0, 0, 0, 0, 400, 400, &[]).unwrap();
        assert_eq!((bmp0.width, bmp0.height), (400, 400));
        let pt1 = doc.page_text(1).unwrap();
        assert!(!search::find_matches(&pt1, "क्षत्रिय", false).is_empty());
        assert!(!search::find_matches(&pt1, "કૃષ્ણ", false).is_empty());

        // Cross-chapter link click resolves to Chapter Two (`page >= 2`).
        let hits = search::find_matches(&pt1, "next chapter", false);
        assert!(!hits.is_empty());
        let target = doc.link_at(1, hits[0].boxes[0].x + 2.0, hits[0].boxes[0].y + 2.0);
        assert!(matches!(target, Some(LinkTarget::Internal { page, .. }) if page >= 2));

        // Position (chapter, char_offset) survives re-pagination at larger font.
        let (ch, off) = doc.page_pos_at(2, 40.0).unwrap();
        let big = doc.repaginate(TextViewSettings { font_size_pt: 18.0, ..TextViewSettings::epub_default() }).unwrap();
        let (mapped_pg, _) = big.page_for_pos(ch, off).unwrap();
        assert!(mapped_pg >= 2);
    }
}
