use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::bookmarks::{self, Bookmark, Favourite};
use crate::document::Document;
use crate::outline::OutlineItem;
use crate::text::TextRenderer;
use crate::textinput::TextInput;
use crate::toolbar::RectPx;
use crate::tooltip::TooltipTarget;

pub const DEFAULT_WIDTH_LOGICAL: f64 = 240.0;
pub const MIN_WIDTH_LOGICAL: f64 = 160.0;
const MAX_WIDTH_FRAC: f64 = 0.40;
const TAB_BAR_H_LOGICAL: f64 = 32.0;
const ROW_H_LOGICAL: f64 = 28.0;
const WHEEL_STEP_LOGICAL: f64 = 40.0;

const BG_COLOR: u32 = 0x0024_2424;
const TAB_BAR_BG: u32 = 0x0020_2020;
const BORDER_COLOR: u32 = 0x003D_3D3D;
const ROW_HOVER: u32 = 0x0031_363F;
const ROW_SELECTED: u32 = 0x003D_5A80;
const TEXT_MAIN: u32 = 0x00EC_ECEC;
const TEXT_DIM: u32 = 0x009E_9E9E;
const ACCENT: u32 = 0x006A_9EFF;

/// Active tab inside the left sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarTab {
    Bookmarks,
    Favourites,
}

impl SidebarTab {
    pub const ALL: [Self; 2] = [Self::Bookmarks, Self::Favourites];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bookmarks => "Bookmarks",
            Self::Favourites => "Favourites",
        }
    }
}

/// Identifies a collapsible section header inside the Favourites tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionId {
    ThisFile,
    OtherFiles,
}

/// Kind of row inside the flat merged Bookmarks list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookmarkRowKind {
    Outline,
    Bookmark,
}

/// Single flat row inside the merged Bookmarks tab (easily testable ordering).
#[derive(Clone, Debug, PartialEq)]
pub struct BookmarkRow {
    pub kind: BookmarkRowKind,
    pub level: u16,
    pub title: String,
    pub page: usize,
    pub y: f32,
    pub source_idx: usize,
}

/// Stable identifier of a selectable data item inside the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarRowKey {
    Bookmark(usize),
    Outline(usize),
    Favourite(usize),
}

/// Complete state of the removable left sidebar.
pub struct SidebarState {
    pub open: bool,
    pub active_tab: SidebarTab,
    pub last_tab: SidebarTab,
    pub logical_width: f64,
    pub this_file_expanded: bool,
    pub other_files_expanded: bool,
    pub expanded_other_files: HashSet<PathBuf>,
    pub outline: Vec<OutlineItem>,
    pub outline_loaded: bool,
    pub favourites: Vec<Favourite>,
    pub scroll_y: i32,
    pub selected: Option<SidebarRowKey>,
    pub hover_row: Option<usize>,
    pub hover_tab: Option<SidebarTab>,
    pub resizing: bool,
    pub rename: Option<(SidebarRowKey, TextInput)>,
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            open: false,
            active_tab: SidebarTab::Bookmarks,
            last_tab: SidebarTab::Bookmarks,
            logical_width: DEFAULT_WIDTH_LOGICAL,
            this_file_expanded: true,
            other_files_expanded: false,
            expanded_other_files: HashSet::new(),
            outline: Vec::new(),
            outline_loaded: false,
            favourites: Vec::new(),
            scroll_y: 0,
            selected: None,
            hover_row: None,
            hover_tab: None,
            resizing: false,
            rename: None,
        }
    }
}

impl SidebarState {
    /// Hide the sidebar and release all tab-held data from memory.
    pub fn close(&mut self) {
        self.open = false;
        self.clear_outline();
        self.clear_favourites();
        self.other_files_expanded = false;
        self.scroll_y = 0;
        self.selected = None;
        self.hover_row = None;
        self.hover_tab = None;
        self.resizing = false;
        self.rename = None;
    }

    pub fn clear_outline(&mut self) {
        self.outline.clear();
        self.outline.shrink_to_fit();
        self.outline_loaded = false;
    }

    pub fn clear_favourites(&mut self) {
        self.favourites.clear();
        self.favourites.shrink_to_fit();
        self.expanded_other_files.clear();
        self.expanded_other_files.shrink_to_fit();
    }

    /// Clear document-bound outline/selection/scroll when active tab document changes.
    pub fn reset_for_doc_change(&mut self) {
        self.clear_outline();
        self.scroll_y = 0;
        self.selected = None;
        self.hover_row = None;
        self.rename = None;
    }

    /// Switch active sidebar tab, freeing inactive tab data immediately.
    pub fn switch_tab(&mut self, next: SidebarTab) -> bool {
        self.last_tab = next;
        if self.active_tab == next {
            return false;
        }
        match self.active_tab {
            SidebarTab::Bookmarks => self.clear_outline(),
            SidebarTab::Favourites => self.clear_favourites(),
        }
        self.active_tab = next;
        self.scroll_y = 0;
        self.selected = None;
        self.hover_row = None;
        self.rename = None;
        true
    }

    pub fn toggle_section(&mut self, id: SectionId) {
        match id {
            SectionId::ThisFile => self.this_file_expanded = !self.this_file_expanded,
            SectionId::OtherFiles => self.other_files_expanded = !self.other_files_expanded,
        }
    }

    pub fn toggle_other_file(&mut self, key: PathBuf) {
        if !self.expanded_other_files.remove(&key) {
            self.expanded_other_files.insert(key);
        }
    }

    /// Current rendered width in physical pixels (0 when hidden).
    pub fn width_px(&self, win_w: u32, scale: f64) -> u32 {
        if !self.open || win_w < 32 {
            return 0;
        }
        let s = scale.max(0.5);
        let min_px = (MIN_WIDTH_LOGICAL * s).round();
        let max_px = ((win_w as f64) * MAX_WIDTH_FRAC).round().max(min_px);
        (self.logical_width * s).round().clamp(min_px, max_px) as u32
    }

    /// Update width while dragging the right edge, clamped to valid bounds.
    pub fn set_width_from_x(&mut self, px: f64, win_w: u32, scale: f64) -> bool {
        let s = scale.max(0.5);
        let min_px = (MIN_WIDTH_LOGICAL * s).round();
        let max_px = ((win_w as f64) * MAX_WIDTH_FRAC).round().max(min_px);
        let next_logical = px.clamp(min_px, max_px) / s;
        if (next_logical - self.logical_width).abs() < 0.25 {
            return false;
        }
        self.logical_width = next_logical;
        true
    }

    pub fn clamp_scroll(&mut self, layout: &SidebarLayout, active_path: Option<&Path>, bookmarks: &[Bookmark]) {
        let count = visible_rows(self, active_path, bookmarks).len();
        let total_h = count as i32 * layout.row_h as i32;
        let max_s = (total_h - layout.list_rect.h as i32).max(0);
        self.scroll_y = self.scroll_y.clamp(0, max_s);
    }

    pub fn wheel_scroll(
        &mut self,
        delta_lines: f64,
        layout: &SidebarLayout,
        active_path: Option<&Path>,
        bookmarks: &[Bookmark],
    ) -> bool {
        let old = self.scroll_y;
        let step = (WHEEL_STEP_LOGICAL * layout.scale).round();
        self.scroll_y -= (delta_lines * step).round() as i32;
        self.clamp_scroll(layout, active_path, bookmarks);
        self.scroll_y != old
    }

    pub fn start_rename(&mut self, key: SidebarRowKey, heading: &str) -> bool {
        if matches!(key, SidebarRowKey::Outline(_)) {
            return false;
        }
        let mut input = TextInput::default();
        input.text = heading.to_string();
        input.focus_select_all();
        self.selected = Some(key);
        self.rename = Some((key, input));
        true
    }

    pub fn finish_rename(&mut self) -> Option<(SidebarRowKey, String)> {
        let (key, input) = self.rename.take()?;
        let trimmed = input.text.trim().to_string();
        Some((key, trimmed))
    }

    pub fn cancel_rename(&mut self) -> bool {
        self.rename.take().is_some()
    }
}

/// Geometry of the open sidebar panel.
#[derive(Clone, Copy, Debug)]
pub struct SidebarLayout {
    pub rect: RectPx,
    pub tab_rects: [RectPx; 2],
    pub close_rect: RectPx,
    pub list_rect: RectPx,
    pub row_h: u32,
    pub scale: f64,
}

impl SidebarLayout {
    pub fn row_rect(&self, idx: usize, scroll_y: i32) -> RectPx {
        let ry = self.list_rect.y as i32 + idx as i32 * self.row_h as i32 - scroll_y;
        RectPx {
            x: self.list_rect.x,
            y: ry.max(0) as u32,
            w: self.list_rect.w,
            h: if ry < 0 { 0 } else { self.row_h },
        }
    }

    pub fn is_on_resize_edge(&self, px: f64, py: f64) -> bool {
        let edge_x = (self.rect.x + self.rect.w) as f64;
        let tol = (4.0 * self.scale).max(4.0);
        py >= self.rect.y as f64 && py <= (self.rect.y + self.rect.h) as f64 && (px - edge_x).abs() <= tol
    }
}

/// Interactive hit-test target inside the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarHit {
    Tab(SidebarTab),
    Close,
    ToggleSection(SectionId),
    ToggleOtherFile(PathBuf),
    ToggleOutline(usize),
    Bookmark(usize, usize),
    Outline(usize, usize),
    Favourite(usize, usize),
    Background,
    Outside,
}

/// Visual row generated transiently for drawing and hit-testing.
#[derive(Clone)]
pub enum DisplayRow {
    Merged(BookmarkRow),
    Section { id: SectionId, title: &'static str, expanded: bool },
    OtherFile { key: PathBuf, name: String, count: usize, expanded: bool },
    Favourite { fav_idx: usize, indent: u16 },
}

impl DisplayRow {
    pub fn key(&self) -> Option<SidebarRowKey> {
        match self {
            Self::Merged(r) => Some(match r.kind {
                BookmarkRowKind::Outline => SidebarRowKey::Outline(r.source_idx),
                BookmarkRowKind::Bookmark => SidebarRowKey::Bookmark(r.source_idx),
            }),
            Self::Favourite { fav_idx, .. } => Some(SidebarRowKey::Favourite(*fav_idx)),
            _ => None,
        }
    }
}

/// Action returned when jumping to a clicked sidebar item.
pub enum SidebarJump {
    None,
    Page { page: usize, offset_pt: f32 },
    File { path: PathBuf, page: usize, offset_pt: f32 },
}

pub fn compute_layout(open: bool, side_w: u32, top_y: u32, win_h: u32, scale: f64) -> Option<SidebarLayout> {
    if !open || side_w < 8 || win_h <= top_y {
        return None;
    }
    let s = scale.max(0.5);
    let h = win_h - top_y;
    let tab_h = ((TAB_BAR_H_LOGICAL * s).round() as u32).min(h);
    let inner_w = side_w.saturating_sub(1);
    let close_w = tab_h.min(inner_w / 4);
    let tabs_w = inner_w.saturating_sub(close_w);
    let tw = tabs_w / 2;
    let tab_rects = [
        RectPx { x: 0, y: top_y, w: tw, h: tab_h },
        RectPx { x: tw, y: top_y, w: tabs_w.saturating_sub(tw), h: tab_h },
    ];
    let close_rect = RectPx { x: tabs_w, y: top_y, w: close_w, h: tab_h };
    let list_y = top_y + tab_h;
    let list_rect = RectPx {
        x: 0,
        y: list_y,
        w: inner_w,
        h: win_h.saturating_sub(list_y),
    };
    Some(SidebarLayout {
        rect: RectPx { x: 0, y: top_y, w: side_w, h },
        tab_rects,
        close_rect,
        list_rect,
        row_h: (ROW_H_LOGICAL * s).round().max(18.0) as u32,
        scale: s,
    })
}

/// Build the flat interleaved Bookmarks list sorted by `(page, y)` with outline entries first on ties.
pub fn build_merged_bookmark_rows(outline: &[OutlineItem], bookmarks: &[Bookmark]) -> Vec<BookmarkRow> {
    let mut rows = Vec::with_capacity(outline.len() + bookmarks.len());
    for (idx, item) in outline.iter().enumerate() {
        let (page, y) = effective_outline_pos(outline, idx, item);
        rows.push(BookmarkRow {
            kind: BookmarkRowKind::Outline,
            level: item.depth,
            title: item.title.clone(),
            page,
            y,
            source_idx: idx,
        });
    }
    for (idx, bm) in bookmarks.iter().enumerate() {
        rows.push(BookmarkRow {
            kind: BookmarkRowKind::Bookmark,
            level: 0,
            title: bm.display_title(),
            page: bm.page,
            y: bm.offset_pt.max(0.0),
            source_idx: idx,
        });
    }
    rows.sort_by(|a, b| {
        let ka = if a.kind == BookmarkRowKind::Outline { 0u8 } else { 1u8 };
        let kb = if b.kind == BookmarkRowKind::Outline { 0u8 } else { 1u8 };
        a.page
            .cmp(&b.page)
            .then_with(|| a.y.total_cmp(&b.y))
            .then_with(|| ka.cmp(&kb))
            .then_with(|| a.source_idx.cmp(&b.source_idx))
    });
    rows
}

fn effective_outline_pos(outline: &[OutlineItem], idx: usize, item: &OutlineItem) -> (usize, f32) {
    if let Some(p) = item.page {
        return (p, item.dest_y_pt.unwrap_or(0.0).max(0.0));
    }
    for child in &outline[idx + 1..] {
        if child.depth <= item.depth {
            break;
        }
        if let Some(p) = child.page {
            return (p, child.dest_y_pt.unwrap_or(0.0).max(0.0));
        }
    }
    (usize::MAX, 0.0)
}

/// Build the ordered list of display rows for the active sidebar tab.
pub fn visible_rows(state: &SidebarState, active_path: Option<&Path>, bookmarks: &[Bookmark]) -> Vec<DisplayRow> {
    match state.active_tab {
        SidebarTab::Bookmarks => build_merged_bookmark_rows(&state.outline, bookmarks)
            .into_iter()
            .map(DisplayRow::Merged)
            .collect(),
        SidebarTab::Favourites => {
            let mut rows = Vec::new();
            build_favourites_tab_rows(state, active_path, &mut rows);
            rows
        }
    }
}

fn build_favourites_tab_rows(state: &SidebarState, active_path: Option<&Path>, rows: &mut Vec<DisplayRow>) {
    if let Some(ap) = active_path {
        rows.push(DisplayRow::Section {
            id: SectionId::ThisFile,
            title: "This file",
            expanded: state.this_file_expanded,
        });
        if state.this_file_expanded {
            for (idx, fav) in state.favourites.iter().enumerate() {
                if bookmarks::paths_equal(&fav.path, ap) {
                    rows.push(DisplayRow::Favourite { fav_idx: idx, indent: 0 });
                }
            }
        }
    }

    let groups = group_other_files(&state.favourites, active_path);
    if !groups.is_empty() {
        rows.push(DisplayRow::Section {
            id: SectionId::OtherFiles,
            title: "Other files",
            expanded: state.other_files_expanded,
        });
        if state.other_files_expanded {
            for (key, name, indices) in groups {
                let expanded = state.expanded_other_files.contains(&key);
                rows.push(DisplayRow::OtherFile {
                    key: key.clone(),
                    name,
                    count: indices.len(),
                    expanded,
                });
                if expanded {
                    for fav_idx in indices {
                        rows.push(DisplayRow::Favourite { fav_idx, indent: 1 });
                    }
                }
            }
        }
    }
}

fn group_other_files(favourites: &[Favourite], active_path: Option<&Path>) -> Vec<(PathBuf, String, Vec<usize>)> {
    let mut groups: Vec<(PathBuf, String, Vec<usize>)> = Vec::new();
    for (idx, fav) in favourites.iter().enumerate() {
        if active_path.is_some_and(|ap| bookmarks::paths_equal(&fav.path, ap)) {
            continue;
        }
        if let Some(pos) = groups.iter().position(|(k, _, _)| bookmarks::paths_equal(k, &fav.path)) {
            groups[pos].2.push(idx);
        } else {
            let key = crate::tabs::normalize_path(&fav.path);
            let name = crate::tabs::file_title(&fav.path);
            groups.push((key, name, vec![idx]));
        }
    }
    groups
}

pub fn hit_test(
    layout: &SidebarLayout,
    state: &SidebarState,
    active_path: Option<&Path>,
    bookmarks: &[Bookmark],
    px: f64,
    py: f64,
) -> SidebarHit {
    if !layout.rect.contains(px, py) {
        return SidebarHit::Outside;
    }
    if layout.close_rect.contains(px, py) {
        return SidebarHit::Close;
    }
    for (idx, tab) in SidebarTab::ALL.iter().enumerate() {
        if layout.tab_rects[idx].contains(px, py) {
            return SidebarHit::Tab(*tab);
        }
    }
    if layout.list_rect.contains(px, py) {
        let rel_y = py - layout.list_rect.y as f64 + state.scroll_y as f64;
        if rel_y >= 0.0 {
            let visual_idx = (rel_y / layout.row_h as f64) as usize;
            let rows = visible_rows(state, active_path, bookmarks);
            if let Some(row) = rows.get(visual_idx) {
                return hit_display_row(layout, state, row, visual_idx, px);
            }
        }
    }
    SidebarHit::Background
}

fn hit_display_row(
    layout: &SidebarLayout,
    state: &SidebarState,
    row: &DisplayRow,
    visual_idx: usize,
    px: f64,
) -> SidebarHit {
    match row {
        DisplayRow::Merged(r) => match r.kind {
            BookmarkRowKind::Bookmark => SidebarHit::Bookmark(visual_idx, r.source_idx),
            BookmarkRowKind::Outline => {
                if state.outline[r.source_idx].first_child.is_some() && hit_triangle(layout, r.level, px) {
                    SidebarHit::ToggleOutline(r.source_idx)
                } else {
                    SidebarHit::Outline(visual_idx, r.source_idx)
                }
            }
        },
        DisplayRow::Section { id, .. } => SidebarHit::ToggleSection(*id),
        DisplayRow::OtherFile { key, .. } => SidebarHit::ToggleOtherFile(key.clone()),
        DisplayRow::Favourite { fav_idx, .. } => SidebarHit::Favourite(visual_idx, *fav_idx),
    }
}

/// Visual row index (used for hover highlighting / rect lookup) if currently present.
pub fn hover_visual_row(
    layout: &SidebarLayout,
    state: &SidebarState,
    active_path: Option<&Path>,
    bookmarks: &[Bookmark],
    px: f64,
    py: f64,
) -> Option<usize> {
    if !layout.list_rect.contains(px, py) {
        return None;
    }
    let rel_y = py - layout.list_rect.y as f64 + state.scroll_y as f64;
    if rel_y < 0.0 {
        return None;
    }
    let idx = (rel_y / layout.row_h as f64) as usize;
    let rows = visible_rows(state, active_path, bookmarks);
    (idx < rows.len()).then_some(idx)
}

fn hit_triangle(layout: &SidebarLayout, depth: u16, px: f64) -> bool {
    let pad = 8.0 * layout.scale;
    let indent = depth as f64 * 14.0 * layout.scale;
    let tri_x0 = pad + indent - 2.0 * layout.scale;
    let tri_x1 = pad + indent + 16.0 * layout.scale;
    px >= tri_x0 && px <= tri_x1
}

/// Expand or collapse an outline node lazily. Collapsing drops all descendant items from memory.
pub fn toggle_outline_node(state: &mut SidebarState, idx: usize, doc: &dyn Document) -> bool {
    let Some(item) = state.outline.get(idx).cloned() else {
        return false;
    };
    let Some(first_child) = item.first_child else {
        return false;
    };
    if item.expanded {
        let end = ((idx + 1)..state.outline.len())
            .find(|&i| state.outline[i].depth <= item.depth)
            .unwrap_or(state.outline.len());
        state.outline.drain((idx + 1)..end);
        state.outline[idx].expanded = false;
        return true;
    }
    let children = doc.outline_children(Some(first_child), item.depth.saturating_add(1));
    state.outline[idx].expanded = true;
    if !children.is_empty() {
        state.outline.splice((idx + 1)..(idx + 1), children);
    }
    true
}

/// Resolve the jump target for clicking a bookmark, outline, or favourite item.
pub fn jump_for_key(state: &SidebarState, bookmarks: &[Bookmark], key: SidebarRowKey) -> SidebarJump {
    match key {
        SidebarRowKey::Outline(idx) => match state.outline.get(idx) {
            Some(it) if it.page.is_some() => SidebarJump::Page {
                page: it.page.unwrap_or(0),
                offset_pt: it.dest_y_pt.unwrap_or(0.0).max(0.0),
            },
            _ => SidebarJump::None,
        },
        SidebarRowKey::Bookmark(idx) => match bookmarks.get(idx) {
            Some(bm) => SidebarJump::Page { page: bm.page, offset_pt: bm.offset_pt.max(0.0) },
            None => SidebarJump::None,
        },
        SidebarRowKey::Favourite(idx) => match state.favourites.get(idx) {
            Some(fav) => SidebarJump::File {
                path: fav.path.clone(),
                page: fav.page,
                offset_pt: fav.offset_pt.max(0.0),
            },
            None => SidebarJump::None,
        },
    }
}

/// Compute a tooltip for a hovered sidebar visual row.
pub fn tooltip_for_visual_row(
    layout: &SidebarLayout,
    state: &SidebarState,
    active_path: Option<&Path>,
    bookmarks: &[Bookmark],
    visual_idx: usize,
    text: Option<&mut TextRenderer>,
) -> Option<TooltipTarget> {
    let row_rect = visual_row_rect(layout, state.scroll_y, visual_idx)?;
    let rows = visible_rows(state, active_path, bookmarks);
    let row = rows.get(visual_idx)?;
    let px = (12.5 * layout.scale) as f32;
    match row {
        DisplayRow::Favourite { fav_idx, .. } => {
            let fav = state.favourites.get(*fav_idx)?;
            let label = fav.display_title();
            Some(TooltipTarget::text(row_rect, format!("{label}\n{}", fav.path.to_string_lossy())))
        }
        DisplayRow::OtherFile { key, .. } => {
            Some(TooltipTarget::text(row_rect, key.to_string_lossy().into_owned()))
        }
        DisplayRow::Merged(r) => {
            let has_icon = r.kind == BookmarkRowKind::Bookmark || state.outline[r.source_idx].first_child.is_some();
            let max_w = text_width_for_row(layout, r.level, has_icon);
            let tr = text?;
            let (_, clipped) = ellipsize(tr, &r.title, px, max_w);
            clipped.then(|| TooltipTarget::text(row_rect, r.title.clone()))
        }
        DisplayRow::Section { .. } => None,
    }
}

pub fn visual_row_rect(layout: &SidebarLayout, scroll_y: i32, idx: usize) -> Option<RectPx> {
    let ry = layout.list_rect.y as i32 + idx as i32 * layout.row_h as i32 - scroll_y;
    if ry + layout.row_h as i32 <= layout.list_rect.y as i32 || ry >= (layout.list_rect.y + layout.list_rect.h) as i32 {
        return None;
    }
    Some(RectPx {
        x: layout.list_rect.x + 2,
        y: ry.max(layout.list_rect.y as i32) as u32,
        w: layout.list_rect.w.saturating_sub(4),
        h: layout.row_h,
    })
}

fn text_width_for_row(layout: &SidebarLayout, depth: u16, has_prefix_icon: bool) -> u32 {
    let pad = (8.0 * layout.scale).round() as u32;
    let indent = (depth as f64 * 14.0 * layout.scale).round() as u32;
    let icon = if has_prefix_icon { (16.0 * layout.scale).round() as u32 } else { 0 };
    layout.list_rect.w.saturating_sub(pad * 2 + indent + icon)
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    layout: &SidebarLayout,
    state: &mut SidebarState,
    active_path: Option<&Path>,
    bookmarks: &[Bookmark],
    mut text: Option<&mut TextRenderer>,
) {
    fill_rect(buf, win_w, win_h, layout.rect.x, layout.rect.y, layout.rect.w, layout.rect.h, BG_COLOR);
    draw_rows(buf, win_w, win_h, layout, state, active_path, bookmarks, text.as_deref_mut());
    draw_tab_bar(buf, win_w, win_h, layout, state, text);

    let bx = layout.rect.x + layout.rect.w.saturating_sub(1);
    fill_rect(buf, win_w, win_h, bx, layout.rect.y, 1, layout.rect.h, BORDER_COLOR);
}

fn draw_tab_bar(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    layout: &SidebarLayout,
    state: &SidebarState,
    mut text: Option<&mut TextRenderer>,
) {
    let bar_h = layout.list_rect.y.saturating_sub(layout.rect.y);
    fill_rect(buf, win_w, win_h, layout.rect.x, layout.rect.y, layout.list_rect.w, bar_h, TAB_BAR_BG);

    let px = (12.0 * layout.scale) as f32;
    let line_h = (2.0 * layout.scale).round().max(2.0) as u32;
    for (idx, tab) in SidebarTab::ALL.iter().enumerate() {
        let r = layout.tab_rects[idx];
        let active = state.active_tab == *tab;
        if !active && state.hover_tab == Some(*tab) {
            fill_rect(buf, win_w, win_h, r.x, r.y, r.w, r.h, ROW_HOVER);
        }
        let fg = if active { TEXT_MAIN } else { TEXT_DIM };
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_text_in_rect(buf, win_w, win_h, r.x as i32, r.y as i32, r.w, r.h, tab.label(), px, fg, true, false);
        }
        if active && r.h > line_h {
            fill_rect(buf, win_w, win_h, r.x + 6, r.y + r.h - line_h - 1, r.w.saturating_sub(12), line_h, ACCENT);
        }
    }
    let cr = layout.close_rect;
    if let Some(tr) = text.as_deref_mut() {
        tr.draw_text_in_rect(buf, win_w, win_h, cr.x as i32, cr.y as i32, cr.w, cr.h, "×", (15.0 * layout.scale) as f32, TEXT_DIM, true, false);
    }
    fill_rect(buf, win_w, win_h, layout.list_rect.x, layout.list_rect.y.saturating_sub(1), layout.list_rect.w, 1, BORDER_COLOR);
}

#[allow(clippy::too_many_arguments)]
fn draw_rows(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    layout: &SidebarLayout,
    state: &mut SidebarState,
    active_path: Option<&Path>,
    bookmarks: &[Bookmark],
    mut text: Option<&mut TextRenderer>,
) {
    let rows = visible_rows(state, active_path, bookmarks);
    let first = (state.scroll_y.max(0) as u32 / layout.row_h) as usize;
    let vis_rows = (layout.list_rect.h / layout.row_h + 2) as usize;
    let end = (first + vis_rows).min(rows.len());
    let px = (12.5 * layout.scale) as f32;
    let pad = (8.0 * layout.scale).round() as u32;

    for idx in first..end {
        let row = &rows[idx];
        let ry = layout.list_rect.y as i32 + idx as i32 * layout.row_h as i32 - state.scroll_y;
        if ry + layout.row_h as i32 <= layout.list_rect.y as i32 || ry >= (layout.list_rect.y + layout.list_rect.h) as i32 {
            continue;
        }
        draw_row_bg(buf, win_w, win_h, layout, state, row, idx, ry);

        if let Some((ren_key, input)) = state.rename.as_mut() {
            if row.key() == Some(*ren_key) && ry >= layout.list_rect.y as i32 {
                let ir = RectPx {
                    x: layout.list_rect.x + 6,
                    y: ry as u32 + 2,
                    w: layout.list_rect.w.saturating_sub(12),
                    h: layout.row_h.saturating_sub(4),
                };
                input.draw(buf, win_w, win_h, layout.scale, ir, text.as_deref_mut());
                continue;
            }
        }

        let (label, depth, prefix, bold) = row_visual(row, state);
        let indent = (depth as f64 * 14.0 * layout.scale).round() as u32;
        let prefix_w = draw_row_prefix(buf, win_w, win_h, layout, ry, pad + indent, prefix);
        let tx = (layout.list_rect.x + pad + indent + prefix_w) as i32;
        let tw = layout.list_rect.w.saturating_sub(pad * 2 + indent + prefix_w);
        if let Some(tr) = text.as_deref_mut() {
            let (shown, _) = ellipsize(tr, &label, px, tw);
            if bold {
                tr.draw_bold_left_in_rect(buf, win_w, win_h, tx, ry, tw, layout.row_h, &shown, px, TEXT_MAIN);
            } else {
                tr.draw_text_in_rect(buf, win_w, win_h, tx, ry, tw, layout.row_h, &shown, px, TEXT_MAIN, false, false);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum RowPrefix {
    None,
    Triangle(bool),
    Ribbon,
}

#[allow(clippy::too_many_arguments)]
fn draw_row_prefix(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    layout: &SidebarLayout,
    ry: i32,
    x_pos: u32,
    prefix: RowPrefix,
) -> u32 {
    match prefix {
        RowPrefix::None => 0,
        RowPrefix::Triangle(expanded) => {
            draw_triangle(buf, win_w, win_h, layout.list_rect.x + x_pos, ry, layout.row_h, layout.scale, expanded, TEXT_DIM, layout.list_rect.y);
            (16.0 * layout.scale).round() as u32
        }
        RowPrefix::Ribbon => {
            draw_mini_ribbon(buf, win_w, win_h, layout.list_rect.x + x_pos, ry, layout.row_h, layout.scale, layout.list_rect.y);
            (16.0 * layout.scale).round() as u32
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_row_bg(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    layout: &SidebarLayout,
    state: &SidebarState,
    row: &DisplayRow,
    idx: usize,
    ry: i32,
) {
    let clipped_y = ry.max(layout.list_rect.y as i32) as u32;
    let bg_h = ((ry + layout.row_h as i32).min((layout.list_rect.y + layout.list_rect.h) as i32) - clipped_y as i32).max(0) as u32;
    let is_selected = row.key().is_some() && state.selected == row.key();
    let is_hovered = state.hover_row == Some(idx);
    if is_selected {
        fill_rect(buf, win_w, win_h, layout.list_rect.x + 2, clipped_y, layout.list_rect.w.saturating_sub(4), bg_h, ROW_SELECTED);
    } else if is_hovered {
        fill_rect(buf, win_w, win_h, layout.list_rect.x + 2, clipped_y, layout.list_rect.w.saturating_sub(4), bg_h, ROW_HOVER);
    }
}

fn row_visual(row: &DisplayRow, state: &SidebarState) -> (String, u16, RowPrefix, bool) {
    match row {
        DisplayRow::Merged(r) => match r.kind {
            BookmarkRowKind::Bookmark => (r.title.clone(), 0, RowPrefix::Ribbon, false),
            BookmarkRowKind::Outline => {
                let tri = state.outline.get(r.source_idx).and_then(|o| o.first_child.map(|_| o.expanded));
                let prefix = tri.map_or(RowPrefix::None, RowPrefix::Triangle);
                (r.title.clone(), r.level, prefix, false)
            }
        },
        DisplayRow::Section { title, expanded, .. } => ((*title).to_string(), 0, RowPrefix::Triangle(*expanded), true),
        DisplayRow::OtherFile { name, count, expanded, .. } => {
            (format!("{name} ({count})"), 1, RowPrefix::Triangle(*expanded), false)
        }
        DisplayRow::Favourite { fav_idx, indent } => {
            (state.favourites[*fav_idx].display_title(), *indent, RowPrefix::None, false)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_mini_ribbon(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    x0: u32,
    row_y: i32,
    row_h: u32,
    scale: f64,
    clip_y: u32,
) {
    let w = (8.0 * scale).round().max(6.0) as u32;
    let h = (12.0 * scale).round().max(9.0) as u32;
    let rx = x0 + (2.0 * scale).round() as u32;
    let ry = row_y + (row_h as i32 - h as i32) / 2;
    let half = w as i32 / 2;
    let notch_h = (w / 2).max(2);
    for dy in 0..h {
        let py = ry + dy as i32;
        if py < clip_y as i32 || py >= win_h as i32 {
            continue;
        }
        for dx in 0..w {
            let px = rx + dx;
            if px >= win_w {
                continue;
            }
            let cut = (notch_h as i32 - (dx as i32 - half).abs()).max(0) as u32;
            if h - 1 - dy < cut {
                continue;
            }
            buf[py as usize * win_w as usize + px as usize] = ACCENT;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_triangle(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    x0: u32,
    row_y: i32,
    row_h: u32,
    scale: f64,
    expanded: bool,
    color: u32,
    clip_y: u32,
) {
    let sz = (4.0 * scale).round().max(3.0) as i32;
    let cx = x0 as i32 + sz + 1;
    let cy = row_y + row_h as i32 / 2;
    if expanded {
        for dy in -sz / 2..=sz {
            let half = sz - (dy + sz / 2) / 2;
            let py = cy + dy;
            if py >= clip_y as i32 && half >= 0 {
                fill_rect(buf, win_w, win_h, (cx - half).max(0) as u32, py as u32, (half * 2 + 1) as u32, 1, color);
            }
        }
    } else {
        for dy in -sz..=sz {
            let w = (sz + 1 - dy.abs()).max(1) as u32;
            let py = cy + dy;
            if py >= clip_y as i32 {
                fill_rect(buf, win_w, win_h, (cx - sz / 2).max(0) as u32, py as u32, w, 1, color);
            }
        }
    }
}

fn ellipsize(tr: &mut TextRenderer, text: &str, px: f32, max_w: u32) -> (String, bool) {
    if max_w < 8 || tr.measure_text(text, px).0 <= max_w {
        return (text.to_string(), false);
    }
    let mut best = 0usize;
    for (idx, _) in text.char_indices() {
        let candidate = format!("{}...", &text[..idx]);
        if tr.measure_text(&candidate, px).0 <= max_w {
            best = idx;
        } else {
            break;
        }
    }
    (format!("{}...", &text[..best]), true)
}

/// Draw the `#6A9EFF` notched bookmark ribbon in the top-right corner of a visible page.
#[allow(clippy::too_many_arguments)]
pub fn draw_bookmark_ribbon(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    page_x: i32,
    page_y: i32,
    page_w: u32,
    page_h: u32,
    min_x: u32,
    min_y: u32,
    scale: f64,
) {
    let w = (12.0 * scale).round().max(8.0) as u32;
    let h = (20.0 * scale).round().max(12.0) as u32;
    let right_pad = (12.0 * scale).round().max(6.0) as u32;
    if page_w < w + right_pad * 2 || page_h < h + 4 {
        return;
    }
    let x0 = page_x + page_w as i32 - right_pad as i32 - w as i32;
    let y0 = page_y;
    let half = w as i32 / 2;
    let notch_h = (w / 2).max(3);
    for dy in 0..h {
        let py = y0 + dy as i32;
        if py < min_y as i32 || py >= win_h as i32 {
            continue;
        }
        for dx in 0..w {
            let px = x0 + dx as i32;
            if px < min_x as i32 || px >= win_w as i32 {
                continue;
            }
            let cut = (notch_h as i32 - (dx as i32 - half).abs()).max(0) as u32;
            if h - 1 - dy < cut {
                continue;
            }
            buf[py as usize * win_w as usize + px as usize] = ACCENT;
        }
    }
}

fn fill_rect(buf: &mut [u32], win_w: u32, win_h: u32, x: u32, y: u32, w: u32, h: u32, color: u32) {
    let x1 = (x + w).min(win_w);
    let y1 = (y + h).min(win_h);
    for row in y..y1 {
        let start = row as usize * win_w as usize + x as usize;
        let end = row as usize * win_w as usize + x1 as usize;
        if start < end && end <= buf.len() {
            buf[start..end].fill(color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyDoc;
    impl Document for DummyDoc {
        fn page_count(&self) -> usize { 10 }
        fn page_size(&self, _: usize, _: u16) -> (f32, f32) { (612.0, 792.0) }
        fn page_text(&self, _: usize) -> Result<crate::document::PageText, String> { unreachable!() }
        fn render_page(&self, _: usize, _: f32, _: u16) -> Result<crate::document::Bitmap, String> { unreachable!() }
        fn render_region(&self, _: usize, _: f32, _: u16, _: u32, _: u32, _: u32, _: u32, _: &[(u32, i32)]) -> Result<crate::document::Bitmap, String> { unreachable!() }
        fn outline_children(&self, parent: Option<(u32, i32)>, depth: u16) -> Vec<OutlineItem> {
            match parent {
                Some((10, 0)) => vec![OutlineItem {
                    title: "Child".into(), page: Some(3), dest_y_pt: Some(40.0), first_child: None, depth, expanded: false,
                }],
                _ => vec![],
            }
        }
    }

    #[test]
    fn merged_bookmarks_tab_orders_by_page_y_with_outline_first_and_collapse() {
        let mut s = SidebarState { open: true, ..SidebarState::default() };
        assert_eq!(SidebarTab::ALL.len(), 2);
        assert!(visible_rows(&s, None, &[]).is_empty());

        s.outline.push(OutlineItem {
            title: "Chapter 1".into(), page: Some(0), dest_y_pt: Some(100.0), first_child: Some((10, 0)), depth: 0, expanded: false,
        });
        s.outline.push(OutlineItem {
            title: "Chapter 2".into(), page: Some(5), dest_y_pt: Some(50.0), first_child: None, depth: 0, expanded: false,
        });
        let bms = vec![
            Bookmark { page: 0, offset_pt: 100.0, heading: "Same Spot".into(), chapter: None, char_offset: None },
            Bookmark { page: 2, offset_pt: 20.0, heading: "Mid Bookmark".into(), chapter: None, char_offset: None },
        ];
        // Expand Chapter 1 (inserts Child at page 3, level 1)
        assert!(toggle_outline_node(&mut s, 0, &DummyDoc));
        let rows = build_merged_bookmark_rows(&s.outline, &bms);
        assert_eq!(rows.len(), 5);
        // Same (page 0, y 100): outline entry first, then bookmark
        assert_eq!(rows[0].kind, BookmarkRowKind::Outline);
        assert_eq!(rows[0].title, "Chapter 1");
        assert_eq!(rows[1].kind, BookmarkRowKind::Bookmark);
        assert_eq!(rows[1].level, 0);
        assert_eq!(rows[1].title, "Same Spot - Page 1");
        // Page 2 bookmark before Page 3 outline child before Page 5 outline
        assert_eq!(rows[2].kind, BookmarkRowKind::Bookmark);
        assert_eq!(rows[2].title, "Mid Bookmark - Page 3");
        assert_eq!(rows[3].kind, BookmarkRowKind::Outline);
        assert_eq!(rows[3].level, 1);
        assert_eq!(rows[4].title, "Chapter 2");

        // Collapse Chapter 1: hides only child outline row, never user bookmarks
        assert!(toggle_outline_node(&mut s, 0, &DummyDoc));
        let collapsed = build_merged_bookmark_rows(&s.outline, &bms);
        assert_eq!(collapsed.len(), 4);
        assert!(collapsed.iter().any(|r| r.kind == BookmarkRowKind::Bookmark && r.title == "Mid Bookmark - Page 3"));

        s.close();
        assert!(!s.open && s.outline.is_empty() && s.favourites.is_empty());
    }

    #[test]
    fn favourites_tab_groups_this_file_and_collapsed_other_files() {
        let mut s = SidebarState { open: true, active_tab: SidebarTab::Favourites, ..SidebarState::default() };
        let active = PathBuf::from("C:\\docs\\a.pdf");
        s.favourites = vec![
            Favourite { path: active.clone(), page: 0, offset_pt: 0.0, heading: "Intro".into(), chapter: None, char_offset: None },
            Favourite { path: PathBuf::from("C:\\docs\\b.pdf"), page: 1, offset_pt: 0.0, heading: "Sec".into(), chapter: None, char_offset: None },
            Favourite { path: PathBuf::from("C:\\docs\\b.pdf"), page: 3, offset_pt: 0.0, heading: "".into(), chapter: None, char_offset: None },
        ];
        let collapsed = visible_rows(&s, Some(&active), &[]);
        assert_eq!(collapsed.len(), 3);
        assert!(matches!(collapsed[2], DisplayRow::Section { id: SectionId::OtherFiles, expanded: false, .. }));

        s.toggle_section(SectionId::OtherFiles);
        let expanded_sec = visible_rows(&s, Some(&active), &[]);
        let key_b = match &expanded_sec[3] {
            DisplayRow::OtherFile { key, count, expanded, .. } => {
                assert_eq!(*count, 2);
                assert!(!*expanded);
                key.clone()
            }
            _ => panic!("expected OtherFile group"),
        };

        s.toggle_other_file(key_b);
        let expanded_file = visible_rows(&s, Some(&active), &[]);
        assert_eq!(expanded_file.len(), 6);
        assert!(matches!(expanded_file[4], DisplayRow::Favourite { fav_idx: 1, indent: 1 }));
        assert!(matches!(expanded_file[5], DisplayRow::Favourite { fav_idx: 2, indent: 1 }));

        assert!(s.switch_tab(SidebarTab::Bookmarks));
        assert!(s.favourites.is_empty());
    }

    #[test]
    fn truncated_and_favourites_tooltips_work() {
        let mut tr = TextRenderer::load().expect("DirectWrite available");
        let sl = compute_layout(true, 240, 60, 800, 1.0).unwrap();
        let long_title = "Very Long Section Title That Definitely Overflows 240 Pixels Width";
        let mut s = SidebarState { open: true, ..SidebarState::default() };
        s.outline.push(OutlineItem {
            title: "Short".into(), page: Some(0), dest_y_pt: None, first_child: None, depth: 0, expanded: false,
        });
        s.outline.push(OutlineItem {
            title: long_title.into(), page: Some(1), dest_y_pt: None, first_child: None, depth: 0, expanded: false,
        });
        assert!(tooltip_for_visual_row(&sl, &s, None, &[], 0, Some(&mut tr)).is_none());
        let tip = tooltip_for_visual_row(&sl, &s, None, &[], 1, Some(&mut tr)).unwrap();
        assert_eq!(tip.label, long_title);

        s.switch_tab(SidebarTab::Favourites);
        let path_str = r"C:\docs\हिन्दी_ફાઇલ.pdf";
        let doc = PathBuf::from(path_str);
        s.favourites.push(Favourite { path: doc.clone(), page: 2, offset_pt: 0.0, heading: "Summary".into(), chapter: None, char_offset: None });
        let fav_tip = tooltip_for_visual_row(&sl, &s, Some(&doc), &[], 1, Some(&mut tr)).unwrap();
        assert_eq!(fav_tip.label, format!("Summary - Page 3\n{path_str}"));
    }
}
