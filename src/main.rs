#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod acroform;
mod annot;
mod annot_pdf;
mod annot_read;
mod backbuffer;
mod cbz_doc;
mod heic_doc;
mod jxl_doc;
mod mobi_doc;
mod xps_doc;
mod bookmarks;
mod crash;
mod document;
mod dwrite_text;
mod epub;
mod epub_css;
mod epub_doc;
mod extract_panel;
mod find;
mod findbar;
mod flow_doc;
mod flow_layout;
mod flow_md;
mod hayro_backend;
mod icons;
mod image_doc;
mod ink;
mod keymap;
mod keys;
mod lastpos;
mod layout;
mod markdown;
#[cfg(feature = "memstats")]
mod memstats;
mod menu;
mod note_editor;
mod outline;
mod pdf_extract;
mod pdf_serialize;
mod pdfwrite;
mod print;
mod recent;
mod recovery;
#[cfg(test)]
mod robust_tests;
mod render_worker;
mod safe_alloc;
mod search;
mod search_web;
mod selection;
mod session;
mod settings_panel;
mod shortcuts_panel;
mod sidebar;
mod single_instance;
mod split_view;
mod tabbar;
mod tabs;
mod text;
mod text_extract;
mod text_file;
mod textarea;
mod textinput;
mod thumb_grid;
mod toolbar;
mod toolpanel;
mod tooltip;
mod xhtml;
mod zip_read;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::process;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, ReleaseDC, SetDIBitsToDevice,
};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

#[cfg(feature = "memstats")]
#[global_allocator]
static COUNTING_ALLOC: memstats::CountingAlloc = memstats::CountingAlloc;

use crate::annot::{AnnotKind, AnnotState, Annotation, Color, ToolColors};
use crate::document::{Bitmap, Document, LinkTarget, PageText, SearchDocFactory, TextBox, rotate_point};
use crate::epub_doc::EpubDocument;
use crate::extract_panel::{ExtractPanel, ExtractPanelEvent};
use crate::find::TabFindState;
use crate::findbar::FindBarHit;
use crate::flow_doc::FlowDocument;
use crate::flow_layout::TextViewSettings;
use crate::hayro_backend::HayroDocument;
use crate::image_doc::ImageDocument;
use crate::keys::{Action, KeyDesc};
use crate::layout::{Layout, PageBox};
use crate::menu::{CloseConfirm, MenuAction, MenuAnchor, MenuClickResult, MenuKeyResult, MenuState, PopupMenuState};
use crate::note_editor::{NoteEditor, NoteEditorEvent};
use crate::pdf_extract::{ActiveExtractJob, ExtractEvent};
use crate::print::{ActivePrintJob, PrintEvent, PrintSnapshot};
use crate::selection::{TextPos, TextSelection};
use crate::settings_panel::{SettingsEvent, SettingsPanel, WheelSource};
use crate::shortcuts_panel::{PanelEvent, ShortcutsPanel};
use crate::sidebar::{SidebarHit, SidebarJump, SidebarLayout, SidebarRowKey, SidebarState, SidebarTab};
use crate::tabbar::{TabHit, TabHover};
use crate::tabs::TabList;
use crate::text::TextRenderer;
use crate::toolbar::{PageBoxState, RectPx, ToolbarHit, ToolbarInfo};
use crate::toolpanel::{PanelHit, PanelKind, PanelView, ToolPanelState};
use crate::tooltip::TooltipTarget;

const BG_COLOR: u32 = 0x00505050;
const EMPTY_TEXT_COLOR: u32 = 0x00CCCCCC;
const MIN_ZOOM: u32 = 25;
const MAX_ZOOM: u32 = 900;
const ZOOM_STEP: u32 = 10;
const ARROW_SCROLL_PX: f32 = 60.0;
const FONT_SIZE_PX: f32 = 13.0;
const PAGE_GAP_PX: f64 = 8.0;
const BAND_ROWS: u32 = 128;

enum AppEvent {
    Search(SearchEvent),
    Print(PrintEvent),
    Extract(ExtractEvent),
    FlowOpen(FlowOpenEvent),
    Render(render_worker::RenderResult),
    RecoveryTick,
    OpenExternalPaths(Vec<PathBuf>),
}

enum LoadedFlowDoc {
    Flow(FlowDocument),
    Epub(EpubDocument),
    Boxed(Box<dyn Document + Send>),
}

impl LoadedFlowDoc {
    fn into_boxed(self) -> Box<dyn Document> {
        match self {
            Self::Flow(d) => Box::new(d),
            Self::Epub(d) => Box::new(d),
            Self::Boxed(d) => d,
        }
    }
}

enum FlowOpenEvent {
    Progress { job_id: u64, pct: u8 },
    Finished { job_id: u64, path: PathBuf, restore_pos: bool, result: Result<LoadedFlowDoc, String> },
}

struct ActiveFlowOpen {
    job_id: u64,
    pct: u8,
    cancel: Arc<AtomicBool>,
}

enum SearchEvent {
    PageBatch {
        tab_id: u64,
        search_id: u64,
        page: usize,
        matches: Vec<Vec<TextBox>>,
    },
    Finished {
        tab_id: u64,
        search_id: u64,
        any_text: bool,
    },
}

struct PageRegion {
    page_index: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    scale: f32,
    rotation: u16,
    rgb: Vec<u8>,
}

impl PageRegion {
    fn from_bitmap(page_index: usize, x: u32, y: u32, scale: f32, rotation: u16, bmp: Bitmap) -> Self {
        let mut rgb = Vec::with_capacity((bmp.width as usize).saturating_mul(bmp.height as usize).saturating_mul(3));
        for px in bmp.pixels.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
        Self { page_index, x, y, width: bmp.width, height: bmp.height, scale, rotation, rgb }
    }

    fn covers(&self, vx: u32, vy: u32, vw: u32, vh: u32, scale: f32, rotation: u16) -> bool {
        self.rotation == rotation
            && (self.scale - scale).abs() < 0.001
            && vx >= self.x
            && vy >= self.y
            && vx + vw <= self.x + self.width
            && vy + vh <= self.y + self.height
    }

    /// Downsample this region into a tiny <= 300x400 px preview (~0.35 MB max) for instant zoom fallback.
    fn downsample_preview(&self) -> Option<Self> {
        const MAX_PREVIEW_W: u32 = 300;
        const MAX_PREVIEW_H: u32 = 400;
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let ratio = (MAX_PREVIEW_W as f64 / self.width as f64)
            .min(MAX_PREVIEW_H as f64 / self.height as f64)
            .min(1.0);
        let pw = ((self.width as f64 * ratio).round() as u32).max(1);
        let ph = ((self.height as f64 * ratio).round() as u32).max(1);
        let len = (pw as usize).saturating_mul(ph as usize).saturating_mul(3);
        let mut rgb = Vec::new();
        if rgb.try_reserve_exact(len).is_err() {
            return None;
        }
        let sw = self.width as usize;
        let sh = self.height as usize;
        for dy in 0..ph as usize {
            let sy = (dy * sh / ph as usize).min(sh - 1);
            let row_off = sy * sw;
            for dx in 0..pw as usize {
                let sx = (dx * sw / pw as usize).min(sw - 1);
                let si = (row_off + sx) * 3;
                if si + 2 < self.rgb.len() {
                    rgb.extend_from_slice(&self.rgb[si..si + 3]);
                } else {
                    rgb.extend_from_slice(&[255, 255, 255]);
                }
            }
        }
        // Keep preview coordinate origin/scale aligned with the source region.
        let eff_scale = self.scale * (pw as f32 / self.width as f32);
        let eff_x = (self.x as f64 * (pw as f64 / self.width as f64)).round() as u32;
        let eff_y = (self.y as f64 * (ph as f64 / self.height as f64)).round() as u32;
        Some(Self {
            page_index: self.page_index,
            x: eff_x,
            y: eff_y,
            width: pw,
            height: ph,
            scale: eff_scale,
            rotation: self.rotation,
            rgb,
        })
    }
}

struct DragState {
    anchor: TextPos,
    press_px: (f64, f64),
    active: bool,
}

struct InkDrag {
    page_strokes: BTreeMap<usize, Vec<Vec<(f32, f32)>>>,
    active_page: Option<usize>,
    scale: f32,
    is_highlighter: bool,
}

struct NoteDrag {
    id: u64,
    page: usize,
    orig_pos: (f32, f32),
    orig_box: (f32, f32),
    resize_corner: Option<annot::CornerHandle>,
    grab_offset_pt: (f32, f32),
    press_px: (f64, f64),
    moved: bool,
    decision: annot::NotePressDecision,
}

struct ViewerApp {
    tabs: TabList,
    text: Option<TextRenderer>,
    proxy: EventLoopProxy<AppEvent>,
    window: Option<Rc<Window>>,
    band_buf: Vec<u32>,
    overlay_buf: Vec<u32>,
    side_buf: Vec<u32>,
    ui_scratch_buf: Vec<u32>,
    layout: Option<Layout>,
    // Keep only regions for pages touching the viewport + margin of the active tab.
    cached_regions: Vec<PageRegion>,
    // Tiny <= 300x400 px (~0.35 MB) zoom fallback previews so old multi-MB sharp slices drop immediately.
    page_previews: Vec<PageRegion>,
    // Keep extracted PageText only for visible pages or pages inside active selection.
    page_texts: BTreeMap<usize, PageText>,
    drag_state: Option<DragState>,
    ink_drag: Option<InkDrag>,
    note_drag: Option<NoteDrag>,
    last_click: Option<(Instant, f64, f64, u8)>,
    cursor_kind: CursorIcon,
    marker_mode: bool,
    marker_tool: AnnotKind,
    pen_mode: bool,
    edit_saved_marks: bool,
    tool_panel: ToolPanelState,
    shortcuts_panel: Option<ShortcutsPanel>,
    settings_panel: Option<SettingsPanel>,
    extract_panel: Option<ExtractPanel>,
    note_editor: Option<NoteEditor>,
    tooltip: Option<TooltipTarget>,
    sidebar: SidebarState,
    sidebar_focused: bool,
    last_sidebar_click: Option<(Instant, SidebarRowKey)>,
    context_page_target: Option<(usize, f32)>,
    context_note_target: Option<(usize, f32, f32)>,
    show_toolbar: bool,
    page_box: PageBoxState,
    last_win_size: (u32, u32),
    cursor_pos: (f64, f64),
    modifiers: ModifiersState,
    zoom_wheel_accum: f32,
    pinch_accum: f64,
    popup_menu: PopupMenuState,
    eat_release: bool,
    key_bindings: Vec<(KeyDesc, Action)>,
    tool_colors: ToolColors,
    recolor_target: Option<u64>,
    context_pos: (i32, i32),
    last_error: Option<String>,
    active_print: Option<ActivePrintJob>,
    active_extract: Option<ActiveExtractJob>,
    active_flow_open: Option<ActiveFlowOpen>,
    pending_open_paths: std::collections::VecDeque<PathBuf>,
    recovery_ticker: recovery::RecoveryTicker,
    next_print_id: u64,
    prefs: lastpos::Prefs,
    default_reader_modal_open: bool,
    default_reader_hover: Option<bool>,
    error_modal: Option<String>,
    error_modal_hover: bool,
    recent_cache: Vec<PathBuf>,
    empty_recent_hover: Option<usize>,
    toolbar_hover: Option<ToolbarHit>,
    findbar_hover: Option<FindBarHit>,
    tabbar_hover: TabHover,
    ipc_window: Option<single_instance::IpcWindow>,
    start_instant: Instant,
    first_draw_timed: bool,
    back_buffer: Option<backbuffer::BackBuffer>,
    render_queue: Arc<render_worker::SharedRenderQueue>,
    render_docs: Arc<std::sync::Mutex<std::collections::HashMap<u64, Arc<hayro_backend::PdfBacking>>>>,
    render_generation: u64,
    next_render_job_id: u64,
    async_render: bool,
    pending_sharp_pages: std::collections::HashMap<usize, (u64, render_worker::RegionPx)>,
    thumb_grid: Option<thumb_grid::ThumbnailGrid>,
    split_view: Option<split_view::SplitView>,
    forms: acroform::FormStore,
    erase_disabled_hwnd: Option<isize>,
    #[cfg(feature = "memstats")]
    memstats_suite_done: bool,
}

fn panel_view(colors: &ToolColors, marker_tool: AnnotKind, kind: PanelKind) -> PanelView<'_> {
    let tool = match kind {
        PanelKind::Marker => marker_tool,
        PanelKind::Pen => AnnotKind::Ink,
    };
    PanelView {
        kind,
        tool,
        color: colors.color_of(tool),
        tool_colors: [
            colors.color_of(AnnotKind::Highlight),
            colors.color_of(AnnotKind::Underline),
            colors.color_of(AnnotKind::StrikeOut),
            colors.color_of(AnnotKind::Squiggly),
        ],
        thickness: colors.thickness_of(tool),
        mark_text_only: colors.mark_text_only(),
        recent: colors.recent(),
    }
}

impl ViewerApp {
    fn new(
        tabs: TabList,
        text: Option<TextRenderer>,
        proxy: EventLoopProxy<AppEvent>,
        initial_error: Option<String>,
        prefs: lastpos::Prefs,
        start_instant: Instant,
    ) -> Self {
        let recovery_ticker = recovery::RecoveryTicker::spawn(proxy.clone());
        let recent_cache = recent::load_recent();
        let render_queue = render_worker::SharedRenderQueue::new();
        let render_docs = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let async_render = render_worker::async_enabled();
        let rw_proxy = proxy.clone();
        render_worker::spawn_render_worker(
            Arc::clone(&render_queue),
            Arc::clone(&render_docs),
            Arc::new(move |res| {
                let _ = rw_proxy.send_event(AppEvent::Render(res));
            }),
        );
        Self {
            tabs,
            text,
            proxy,
            window: None,
            band_buf: Vec::new(),
            overlay_buf: Vec::new(),
            side_buf: Vec::new(),
            ui_scratch_buf: Vec::new(),
            layout: None,
            cached_regions: Vec::new(),
            page_previews: Vec::new(),
            page_texts: BTreeMap::new(),
            drag_state: None,
            ink_drag: None,
            note_drag: None,
            last_click: None,
            cursor_kind: CursorIcon::Default,
            marker_mode: false,
            marker_tool: AnnotKind::Highlight,
            pen_mode: false,
            edit_saved_marks: false,
            tool_panel: ToolPanelState::default(),
            shortcuts_panel: None,
            settings_panel: None,
            extract_panel: None,
            note_editor: None,
            tooltip: None,
            sidebar: SidebarState::default(),
            sidebar_focused: false,
            last_sidebar_click: None,
            context_page_target: None,
            context_note_target: None,
            show_toolbar: true,
            page_box: PageBoxState::default(),
            last_win_size: (0, 0),
            cursor_pos: (-1.0, -1.0),
            modifiers: ModifiersState::empty(),
            zoom_wheel_accum: 0.0,
            pinch_accum: 0.0,
            popup_menu: PopupMenuState::default(),
            eat_release: false,
            key_bindings: keymap::load_key_bindings(),
            tool_colors: ToolColors::default(),
            recolor_target: None,
            context_pos: (0, 0),
            last_error: initial_error,
            active_print: None,
            active_extract: None,
            active_flow_open: None,
            pending_open_paths: std::collections::VecDeque::new(),
            recovery_ticker,
            next_print_id: 1,
            default_reader_modal_open: !prefs.asked_default_reader,
            default_reader_hover: None,
            error_modal: None,
            error_modal_hover: false,
            prefs,
            recent_cache,
            empty_recent_hover: None,
            toolbar_hover: None,
            findbar_hover: None,
            tabbar_hover: TabHover::default(),
            ipc_window: None,
            start_instant,
            first_draw_timed: false,
            back_buffer: None,
            render_queue,
            render_docs,
            render_generation: 1,
            next_render_job_id: 1,
            async_render,
            pending_sharp_pages: std::collections::HashMap::new(),
            thumb_grid: None,
            split_view: None,
            forms: acroform::FormStore::default(),
            erase_disabled_hwnd: None,
            #[cfg(feature = "memstats")]
            memstats_suite_done: false,
        }
    }

    fn top_bars(&self, window: &Window, win_h: u32) -> (u32, u32, u32) {
        self.top_bars_for(win_h, effective_scale(window))
    }

    fn top_bars_for(&self, win_h: u32, scale: f64) -> (u32, u32, u32) {
        let tab_h = tabbar::bar_height(scale).min(win_h);
        let tool_h = if self.show_toolbar {
            toolbar::bar_height(scale).min(win_h.saturating_sub(tab_h))
        } else {
            0
        };
        let find_open = self.tabs.active_tab().is_some_and(|t| t.find.is_some());
        let find_h = if find_open {
            findbar::bar_height(scale).min(win_h.saturating_sub(tab_h + tool_h))
        } else {
            0
        };
        (tab_h, tool_h, find_h)
    }

    fn doc_origin_x(&self, window: &Window) -> u32 {
        self.sidebar.width_px(window.inner_size().width, effective_scale(window))
    }

    fn viewport_size(&self, window: &Window) -> (u32, u32) {
        let size = window.inner_size();
        let (tab_h, tool_h, find_h) = self.top_bars(window, size.height);
        let doc_w = size.width.saturating_sub(self.doc_origin_x(window));
        (doc_w, size.height.saturating_sub(tab_h + tool_h + find_h))
    }

    fn sidebar_layout(&self, window: &Window) -> Option<SidebarLayout> {
        let size = window.inner_size();
        self.sidebar_layout_for(size.width, size.height, effective_scale(window))
    }

    fn sidebar_layout_for(&self, ww: u32, wh: u32, scale: f64) -> Option<SidebarLayout> {
        let (tab_h, tool_h, find_h) = self.top_bars_for(wh, scale);
        let top_y = tab_h + tool_h + find_h;
        let sw = self.sidebar.width_px(ww, scale);
        sidebar::compute_layout(self.sidebar.open, sw, top_y, wh, scale)
    }

    fn rebuild_layout(&mut self) {
        let Some(window) = &self.window else { return };
        let scale = effective_scale(window);
        self.rebuild_layout_for(scale);
    }

    fn rebuild_layout_for(&mut self, ui_scale: f64) {
        let Some(tab) = self.tabs.active_tab() else {
            self.layout = None;
            return;
        };
        let scale = render_scale_for(tab.zoom_percent, ui_scale);
        let gap = (PAGE_GAP_PX * ui_scale).round() as u32;
        self.layout = Some(Layout::build(
            &tab.page_sizes,
            tab.rotation,
            scale,
            gap,
            tab.continuous,
            tab.book_view,
            tab.cover_alone,
            tab.page,
        ));
    }

    fn update_title(&self) {
        self.sync_recovery_ticker();
        let Some(window) = &self.window else { return };
        if let Some(job) = &self.active_flow_open {
            window.set_title(&format!("Preparing document... {}% - Esc to cancel", job.pct));
            return;
        }
        if let Some(job) = &self.active_extract {
            if job.total > 0 {
                window.set_title(&format!("Extracting page {} of {} - Esc to cancel", job.page, job.total));
                return;
            }
        }
        if let Some(job) = &self.active_print {
            if job.total > 0 {
                window.set_title(&format!("Printing page {} of {} - Esc to cancel", job.page, job.total));
                return;
            }
        }
        let title = if let Some(err) = &self.last_error {
            match self.tabs.active_tab() {
                Some(tab) => format!("{} - Error: {err}", tab.title),
                None => format!("OharaPDF - Error: {err}"),
            }
        } else if let Some(tab) = self.tabs.active_tab() {
            let total = tab.page_sizes.len();
            let prefix = if tab.annots.is_dirty() || self.forms.is_dirty() { "*" } else { "" };
            let win_name = tab
                .document
                .as_deref()
                .and_then(|d| crash::guard_call(|| d.display_title().map(str::to_string)).ok().flatten())
                .unwrap_or_else(|| tab.title.clone());
            format!("{prefix}{win_name} - page {} / {} - {}%", tab.page + 1, total, tab.zoom_percent)
        } else {
            "OharaPDF".to_string()
        };
        window.set_title(&title);
    }

    fn sync_recovery_ticker(&self) {
        let dirty = self.tabs.items().iter().any(|t| t.annots.is_dirty()) || self.forms.is_dirty();
        self.recovery_ticker.set_dirty(dirty);
    }

    fn fail_active_tab(&mut self, reason: String) {
        self.cached_regions.clear();
        self.page_texts.clear();
        self.drag_state = None;
        self.ink_drag = None;
        self.note_drag = None;
        self.note_editor = None;
        if let Some(tab) = self.tabs.active_tab_mut() {
            if let Some(mut find) = tab.find.take() {
                find.cancel_search();
            }
            tab.selection = None;
            tab.document = None;
            tab.failed_reason = Some(reason);
        }
        self.last_error = None;
        self.update_title();
        self.request_redraw();
    }

    fn check_and_restore_recovery(&mut self) {
        if self.window.is_none() {
            return;
        }
        let check = self.tabs.active_tab_mut().map(|t| {
            let ready = !t.recovery_checked && t.supports_annotations && t.document.is_some();
            if ready {
                t.recovery_checked = true;
            }
            (ready, t.path.clone())
        });
        let Some((true, doc_path)) = check else { return };
        if !recovery::has_newer_recovery(&doc_path) {
            return;
        }
        if !menu::confirm_restore_recovery(self.window.as_deref()) {
            recovery::delete_recovery(&doc_path);
            return;
        }
        if let Ok(items) = recovery::load_recovery(&doc_path) {
            if !items.is_empty() {
                if let Some(tab) = self.tabs.active_tab_mut() {
                    let loaded_res = if let Some(doc) = tab.document.as_deref() {
                        crash::guard_call(|| {
                            recovery::apply_restored(&mut tab.annots, items, &|pg| doc.page_markups(pg));
                        })
                    } else {
                        Ok(())
                    };
                    if let Err(err) = loaded_res {
                        self.fail_active_tab(err);
                        return;
                    }
                    tab.recovery_saved_seq = tab.annots.revision();
                }
                self.update_title();
                self.request_redraw();
            }
        }
    }

    fn handle_recovery_tick(&mut self) {
        for tab in self.tabs.items_mut() {
            if !tab.annots.is_dirty() {
                continue;
            }
            let seq = tab.annots.revision();
            if seq == tab.recovery_saved_seq {
                continue;
            }
            if recovery::save_recovery(&tab.path, tab.annots.items()).is_ok() {
                tab.recovery_saved_seq = seq;
            }
        }
        self.sync_recovery_ticker();
    }

    fn clamp_scroll_and_page(&mut self) {
        let (Some(window), Some(layout)) = (&self.window, &self.layout) else {
            return;
        };
        let (win_w, pdf_h) = self.viewport_size(window);
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        tab.scroll_x = tab.scroll_x.clamp(0, layout.max_scroll_x(win_w));
        tab.scroll_y = tab.scroll_y.clamp(0, layout.max_scroll_y(pdf_h));
        let center_y = layout::center_doc_y(pdf_h, layout.total_height, tab.scroll_y);
        tab.page = layout.page_at_y(center_y);
    }

    fn scroll_by(&mut self, dx: i32, dy: i32) {
        let (Some(window), Some(layout)) = (&self.window, &self.layout) else {
            return;
        };
        let (win_w, pdf_h) = self.viewport_size(window);
        let max_x = layout.max_scroll_x(win_w);
        let max_y = layout.max_scroll_y(pdf_h);

        let Some(tab) = self.tabs.active_tab_mut() else { return };
        let old = (tab.scroll_x, tab.scroll_y, tab.page);
        tab.scroll_x = tab.scroll_x.saturating_add(dx as i64).clamp(0, max_x);
        tab.scroll_y = tab.scroll_y.saturating_add(dy as i64).clamp(0, max_y);
        let center_y = layout::center_doc_y(pdf_h, layout.total_height, tab.scroll_y);
        tab.page = layout.page_at_y(center_y);

        if (tab.scroll_x, tab.scroll_y) != (old.0, old.1) {
            if tab.page != old.2 {
                self.update_title();
            }
            window.request_redraw();
        }
    }

    fn set_zoom(&mut self, new_zoom: u32) {
        let Some(window) = &self.window else { return };
        let (win_w, pdf_h) = self.viewport_size(window);
        self.set_zoom_at(new_zoom, win_w as f64 / 2.0, pdf_h as f64 / 2.0);
    }

    fn set_zoom_at(&mut self, new_zoom: u32, anchor_x: f64, anchor_y: f64) {
        let (Some(window), Some(old_layout)) = (&self.window, &self.layout) else {
            return;
        };
        let Some(tab) = self.tabs.active_tab() else { return };
        let clamped = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if clamped == tab.zoom_percent {
            return;
        }

        let (win_w, pdf_h) = self.viewport_size(window);
        let ratio = render_scale(clamped, window) as f64 / render_scale(tab.zoom_percent, window) as f64;
        let old_doc_x = if old_layout.max_width <= win_w as i64 {
            (win_w as f64 - old_layout.max_width as f64) / 2.0
        } else {
            -(tab.scroll_x as f64)
        };
        let old_doc_y = layout::doc_window_y(pdf_h, old_layout.total_height, tab.scroll_y) as f64;
        let doc_x = anchor_x - old_doc_x;
        let doc_y = anchor_y - old_doc_y;

        if self.async_render && self.tabs.active_tab().is_some_and(|t| t.document.as_deref().is_some_and(|d| d.clone_pdf_backing().is_some())) {
            // Shrink old sharp bitmaps into tiny <= 300x400 px previews and drop the multi-MB buffers immediately.
            for reg in self.cached_regions.drain(..) {
                if let Some(prev) = reg.downsample_preview() {
                    self.page_previews.retain(|p| p.page_index != prev.page_index);
                    self.page_previews.push(prev);
                }
            }
            self.cached_regions.shrink_to_fit();
            self.render_generation = self.render_generation.wrapping_add(1);
            self.pending_sharp_pages.clear();
            self.render_queue.cancel_all_for_new_gen(self.render_generation);
        } else {
            self.cached_regions.clear();
            self.page_previews.clear();
        }
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.zoom_percent = clamped;
        }
        self.rebuild_layout();

        if let (Some(tab), Some(new_layout)) = (self.tabs.active_tab_mut(), &self.layout) {
            let new_x = (doc_x * ratio - anchor_x).round() as i64;
            let new_y = (doc_y * ratio - anchor_y).round() as i64;
            tab.scroll_x = new_x.clamp(0, new_layout.max_scroll_x(win_w));
            tab.scroll_y = new_y.clamp(0, new_layout.max_scroll_y(pdf_h));
        }
        self.refresh_view();
    }

    fn fit_zoom(&mut self, fit_page: bool) {
        let Some(window) = &self.window else { return };
        let Some(tab) = self.tabs.active_tab() else { return };
        let (win_w, pdf_h) = self.viewport_size(window);
        let ui_scale = effective_scale(window);
        let base_scale = (96.0 / 72.0) * ui_scale as f32;
        let gap = (PAGE_GAP_PX * ui_scale).round() as u32;
        let Some(target_zoom) = layout::fit_zoom_percent(
            &tab.page_sizes,
            tab.rotation,
            tab.book_view,
            tab.cover_alone,
            tab.page,
            gap,
            win_w,
            pdf_h,
            base_scale,
            MIN_ZOOM,
            MAX_ZOOM,
            fit_page,
        ) else {
            return;
        };
        let current_page = tab.page;
        self.set_zoom(target_zoom);
        if fit_page {
            self.jump_to_page(current_page);
        }
    }

    fn jump_page(&mut self, delta: isize) {
        let Some(tab) = self.tabs.active_tab() else { return };
        let target = layout::adjacent_page(tab.page_sizes.len(), tab.page, delta, tab.book_view, tab.cover_alone);
        if !tab.page_sizes.is_empty() {
            self.jump_to_page(target);
        }
    }

    fn jump_to_page(&mut self, target: usize) {
        let (Some(window), Some(layout)) = (&self.window, &self.layout) else {
            return;
        };
        let (win_w, pdf_h) = self.viewport_size(window);
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        if tab.page_sizes.is_empty() {
            return;
        }
        let target = target.min(tab.page_sizes.len() - 1);
        let anchor = layout.row_containing_page(target).map_or(target, |r| r.anchor_page());

        if tab.continuous {
            if let Some(top) = layout.page_top(target) {
                tab.scroll_y = top.clamp(0, layout.max_scroll_y(pdf_h));
                tab.scroll_x = tab.scroll_x.clamp(0, layout.max_scroll_x(win_w));
                tab.page = anchor;
                self.update_title();
                window.request_redraw();
            }
        } else if !layout.pages.iter().any(|p| p.page_index == target) || tab.scroll_y != 0 {
            tab.page = target;
            tab.scroll_y = 0;
            self.cached_regions.clear();
            self.rebuild_layout();
            if let (Some(tab), Some(new_layout)) = (self.tabs.active_tab_mut(), &self.layout) {
                tab.page = new_layout.row_containing_page(target).map_or(target, |r| r.anchor_page());
            }
            self.refresh_view();
        }
    }

    fn jump_edge(&mut self, to_end: bool) {
        let is_continuous = self.tabs.active_tab().is_some_and(|t| t.continuous);
        if !is_continuous {
            if let Some(last) = self.tabs.active_tab().and_then(|t| t.page_sizes.len().checked_sub(1)) {
                self.jump_to_page(if to_end { last } else { 0 });
            }
            return;
        }
        let (Some(window), Some(layout)) = (&self.window, &self.layout) else {
            return;
        };
        let (_, pdf_h) = self.viewport_size(window);
        let target_y = if to_end { layout.max_scroll_y(pdf_h) } else { 0 };
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        if tab.scroll_y != target_y {
            tab.scroll_y = target_y;
            let center_y = layout::center_doc_y(pdf_h, layout.total_height, tab.scroll_y);
            tab.page = layout.page_at_y(center_y);
            self.update_title();
            window.request_redraw();
        }
    }

    fn toggle_view_mode(&mut self) {
        self.apply_view_toggle(|tab| tab.continuous = !tab.continuous);
    }

    fn toggle_book_view(&mut self) {
        self.apply_view_toggle(|tab| tab.book_view = !tab.book_view);
    }

    fn toggle_cover_alone(&mut self) {
        self.apply_view_toggle(|tab| tab.cover_alone = !tab.cover_alone);
    }

    fn apply_view_toggle(&mut self, mutate: fn(&mut crate::tabs::Tab)) {
        let (Some(window), Some(old_layout)) = (&self.window, &self.layout) else {
            return;
        };
        let (_, pdf_h) = self.viewport_size(window);
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        let center_y = layout::center_doc_y(pdf_h, old_layout.total_height, tab.scroll_y);
        let page = if tab.continuous { old_layout.page_at_y(center_y) } else { tab.page };
        let offset_in_page = tab.scroll_y - old_layout.page_top(page).unwrap_or(0);

        mutate(tab);
        tab.page = page;
        let to_continuous = tab.continuous;
        if self.async_render && self.tabs.active_tab().is_some_and(|t| t.document.as_deref().is_some_and(|d| d.clone_pdf_backing().is_some())) {
            // Shrink old sharp bitmaps into tiny <= 300x400 px previews and drop the multi-MB buffers immediately.
            for reg in self.cached_regions.drain(..) {
                if let Some(prev) = reg.downsample_preview() {
                    self.page_previews.retain(|p| p.page_index != prev.page_index);
                    self.page_previews.push(prev);
                }
            }
            self.cached_regions.shrink_to_fit();
            self.render_generation = self.render_generation.wrapping_add(1);
            self.pending_sharp_pages.clear();
            self.render_queue.cancel_all_for_new_gen(self.render_generation);
        } else {
            self.cached_regions.clear();
            self.page_previews.clear();
        }
        if let Some(sv) = &mut self.split_view {
            sv.right_region = None;
        }
        self.rebuild_layout();

        if let (Some(tab), Some(new_layout)) = (self.tabs.active_tab_mut(), &self.layout) {
            tab.page = new_layout.row_containing_page(page).map_or(page, |r| r.anchor_page());
            let base = if to_continuous { new_layout.page_top(tab.page).unwrap_or(0) } else { 0 };
            tab.scroll_y = base.saturating_add(offset_in_page).clamp(0, new_layout.max_scroll_y(pdf_h));
        }
        self.refresh_view();
    }

    fn rotate_by(&mut self, delta_deg: i32) {
        let Some(window) = &self.window else { return };
        let (win_w, pdf_h) = self.viewport_size(window);
        let current_page = self.layout.as_ref().zip(self.tabs.active_tab()).map(|(layout, tab)| {
            if tab.continuous {
                let cy = layout::center_doc_y(pdf_h, layout.total_height, tab.scroll_y);
                layout.page_at_y(cy)
            } else {
                tab.page
            }
        });

        let Some(tab) = self.tabs.active_tab_mut() else { return };
        let page = current_page.unwrap_or(tab.page);
        tab.rotation = document::step_rotation(tab.rotation, delta_deg);
        tab.page = page;
        tab.scroll_x = 0;

        if self.async_render && self.tabs.active_tab().is_some_and(|t| t.document.as_deref().is_some_and(|d| d.clone_pdf_backing().is_some())) {
            // Shrink old sharp bitmaps into tiny <= 300x400 px previews and drop the multi-MB buffers immediately.
            for reg in self.cached_regions.drain(..) {
                if let Some(prev) = reg.downsample_preview() {
                    self.page_previews.retain(|p| p.page_index != prev.page_index);
                    self.page_previews.push(prev);
                }
            }
            self.cached_regions.shrink_to_fit();
            self.render_generation = self.render_generation.wrapping_add(1);
            self.pending_sharp_pages.clear();
            self.render_queue.cancel_all_for_new_gen(self.render_generation);
        } else {
            self.cached_regions.clear();
            self.page_previews.clear();
        }
        if let Some(sv) = &mut self.split_view {
            sv.right_region = None;
        }
        self.rebuild_layout();
        if let (Some(tab), Some(layout)) = (self.tabs.active_tab_mut(), &self.layout) {
            tab.page = layout.row_containing_page(page).map_or(page, |r| r.anchor_page());
            let max_x = layout.max_scroll_x(win_w);
            let max_y = layout.max_scroll_y(pdf_h);
            tab.scroll_x = tab.scroll_x.clamp(0, max_x);
            tab.scroll_y = if tab.continuous {
                layout.page_top(tab.page).unwrap_or(0).clamp(0, max_y)
            } else {
                0
            };
        }
        self.last_error = None;
        self.update_title();
        self.request_redraw();
    }

    fn toggle_toolbar(&mut self) {
        self.show_toolbar = !self.show_toolbar;
        self.page_box.cancel();
        self.clamp_scroll_and_page();
        self.last_error = None;
        self.update_title();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn toggle_sidebar(&mut self) {
        let can_toggle = self.sidebar.open || self.tabs.active_tab().is_some_and(|t| t.has_sidebar_items());
        if !can_toggle {
            return;
        }
        self.sidebar.open = !self.sidebar.open;
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.sidebar_open = self.sidebar.open;
        }
        if self.sidebar.open {
            self.ensure_sidebar_tab_data();
        } else {
            self.sidebar.close();
            self.side_buf = Vec::new();
            self.sidebar_focused = false;
        }
        self.tooltip = None;
        self.clamp_scroll_and_page();
        self.update_title();
        self.request_redraw();
    }

    fn show_sidebar_items(&mut self) {
        if !self.tabs.active_tab().is_some_and(|t| t.has_sidebar_items()) {
            return;
        }
        let target_tab = self.sidebar.last_tab;
        self.show_sidebar_tab(target_tab);
    }

    fn show_sidebar_tab(&mut self, tab: SidebarTab) {
        self.sidebar.open = true;
        if let Some(t) = self.tabs.active_tab_mut() {
            t.sidebar_open = true;
        }
        self.sidebar.switch_tab(tab);
        self.ensure_sidebar_tab_data();
        self.tooltip = None;
        self.clamp_scroll_and_page();
        self.update_title();
        self.request_redraw();
    }

    fn sync_sidebar_for_active_doc(&mut self) {
        self.sidebar.reset_for_doc_change();
        self.last_sidebar_click = None;
        self.sidebar_focused = false;
        let should_open = self.tabs.active_tab().is_some_and(|t| t.sidebar_open && t.has_sidebar_items());
        if should_open {
            self.sidebar.open = true;
            self.ensure_sidebar_tab_data();
        } else {
            self.sidebar.close();
            self.side_buf = Vec::new();
        }
    }

    fn clamp_sidebar_scroll(&mut self) {
        if let Some(sl) = self.window.as_ref().and_then(|w| self.sidebar_layout(w)) {
            let active_path = self.tabs.active_tab().map(|t| t.path.clone());
            let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
            self.sidebar.clamp_scroll(&sl, active_path.as_deref(), bms);
        }
    }

    fn ensure_sidebar_tab_data(&mut self) {
        if !self.sidebar.open {
            return;
        }
        match self.sidebar.active_tab {
            SidebarTab::Bookmarks => {
                if !self.sidebar.outline_loaded {
                    let out = if let Some(doc) = self.tabs.active_tab().and_then(|t| t.document.as_deref()) {
                        match crash::guard_call(|| doc.outline_children(None, 0)) {
                            Ok(v) => v,
                            Err(err) => {
                                self.fail_active_tab(err);
                                return;
                            }
                        }
                    } else {
                        Vec::new()
                    };
                    self.sidebar.outline = out;
                    self.sidebar.outline_loaded = true;
                }
            }
            SidebarTab::Favourites => {
                self.sidebar.favourites = bookmarks::load_favourites();
            }
        }
        self.clamp_sidebar_scroll();
    }

    fn current_page_offset_pt(&self) -> (usize, f32) {
        let (Some(window), Some(layout), Some(tab)) = (&self.window, &self.layout, self.tabs.active_tab()) else {
            return (0, 0.0);
        };
        let scale = render_scale(tab.zoom_percent, window);
        let y_px = if tab.continuous {
            layout
                .pages
                .iter()
                .find(|p| p.page_index == tab.page)
                .map_or(0, |b| (tab.scroll_y - b.top).max(0))
        } else {
            tab.scroll_y.max(0)
        };
        (tab.page, y_px as f32 / scale.max(0.01))
    }

    fn toggle_current_bookmark(&mut self) {
        let (page, off) = self.current_page_offset_pt();
        self.toggle_bookmark_at(page, off);
    }

    fn toggle_bookmark_at(&mut self, page: usize, offset_pt: f32) {
        let (had_items, added, save_res) = {
            let Some(tab) = self.tabs.active_tab_mut() else { return };
            let had_items = tab.has_sidebar_items();
            let exists = tab.bookmarks.iter().any(|b| b.page == page);
            let char_offset = tab
                .document
                .as_deref()
                .and_then(|d| d.page_pos_at(page, offset_pt))
                .map(|(ch, off)| (tab.is_epub.then_some(ch), off));
            let heading = if exists {
                String::new()
            } else {
                let h = tab.page_sizes.get(page).map_or(792.0, |s| s.1);
                tab.document.as_deref().map_or_else(String::new, |d| bookmarks::choose_doc_page_heading(d, page, h))
            };
            let added = bookmarks::toggle_bookmark_with_offset(&mut tab.bookmarks, page, offset_pt, char_offset, || heading);
            let res = bookmarks::save_bookmarks_for_doc(&tab.path, &tab.bookmarks);
            (had_items, added, res)
        };
        if let Err(err) = save_res {
            self.last_error = Some(err);
            self.update_title();
        }
        if added && !had_items && !self.sidebar.open {
            self.show_sidebar_tab(SidebarTab::Bookmarks);
            return;
        }
        self.clamp_sidebar_scroll();
        self.request_redraw();
    }

    fn toggle_current_favourite(&mut self) {
        let (page, off) = self.current_page_offset_pt();
        self.toggle_favourite_at(page, off);
    }

    fn toggle_favourite_at(&mut self, page: usize, offset_pt: f32) {
        let (doc_path, had_items, heading, char_offset) = {
            let Some(tab) = self.tabs.active_tab() else { return };
            let had_items = tab.has_sidebar_items();
            let h = tab.page_sizes.get(page).map_or(792.0, |s| s.1);
            let char_offset = tab
                .document
                .as_deref()
                .and_then(|d| d.page_pos_at(page, offset_pt))
                .map(|(ch, off)| (tab.is_epub.then_some(ch), off));
            let using_sb = self.sidebar.open && self.sidebar.active_tab == SidebarTab::Favourites;
            let exists = if using_sb {
                self.sidebar.favourites.iter().any(|f| bookmarks::paths_equal(&f.path, &tab.path) && f.page == page)
            } else {
                bookmarks::load_favourites()
                    .iter()
                    .any(|f| bookmarks::paths_equal(&f.path, &tab.path) && f.page == page)
            };
            let heading = if exists {
                String::new()
            } else {
                tab.document.as_deref().map_or_else(String::new, |d| bookmarks::choose_doc_page_heading(d, page, h))
            };
            (tab.path.clone(), had_items, heading, char_offset)
        };
        let using_sidebar = self.sidebar.open && self.sidebar.active_tab == SidebarTab::Favourites;
        let (added, has_doc_fav, save_res) = if using_sidebar {
            let added = bookmarks::toggle_favourite_with_offset(&mut self.sidebar.favourites, &doc_path, page, offset_pt, char_offset, || heading);
            let has_doc_fav = self.sidebar.favourites.iter().any(|f| bookmarks::paths_equal(&f.path, &doc_path));
            (added, has_doc_fav, bookmarks::save_favourites(&self.sidebar.favourites))
        } else {
            let mut list = bookmarks::load_favourites();
            let added = bookmarks::toggle_favourite_with_offset(&mut list, &doc_path, page, offset_pt, char_offset, || heading);
            let has_doc_fav = list.iter().any(|f| bookmarks::paths_equal(&f.path, &doc_path));
            (added, has_doc_fav, bookmarks::save_favourites(&list))
        };
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.has_file_favourite = has_doc_fav;
        }
        if let Err(err) = save_res {
            self.last_error = Some(err);
            self.update_title();
        }
        if added && !had_items && !self.sidebar.open {
            self.show_sidebar_tab(SidebarTab::Favourites);
            return;
        }
        self.clamp_sidebar_scroll();
        self.request_redraw();
    }

    fn jump_to_page_offset(&mut self, page: usize, offset_pt: f32) {
        let needs_rebuild = self.tabs.active_tab().is_some_and(|t| {
            !t.continuous && !self.layout.as_ref().is_some_and(|l| l.pages.iter().any(|p| p.page_index == page))
        });
        if needs_rebuild {
            if let Some(tab) = self.tabs.active_tab_mut() {
                tab.page = page.min(tab.page_sizes.len().saturating_sub(1));
                tab.scroll_y = 0;
            }
            self.cached_regions.clear();
            self.rebuild_layout();
        }
        let (Some(window), Some(layout)) = (&self.window, &self.layout) else { return };
        let (doc_w, pdf_h) = self.viewport_size(window);
        let scale = self.tabs.active_tab().map_or(1.0, |t| render_scale(t.zoom_percent, window));
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        if tab.page_sizes.is_empty() {
            return;
        }
        let target = page.min(tab.page_sizes.len() - 1);
        let pbox = layout.pages.iter().find(|p| p.page_index == target);
        let y_px = (offset_pt.max(0.0) * scale).round() as i64;
        let clamped_y = pbox.map_or(0, |b| y_px.clamp(0, (b.height.saturating_sub(1)) as i64));
        let base = if tab.continuous { pbox.map_or(0, |b| b.top) } else { 0 };
        tab.scroll_y = base.saturating_add(clamped_y).clamp(0, layout.max_scroll_y(pdf_h));
        tab.scroll_x = tab.scroll_x.clamp(0, layout.max_scroll_x(doc_w));
        tab.page = layout.row_containing_page(target).map_or(target, |r| r.anchor_page());
        self.refresh_view();
    }

    fn open_via_dialog(&mut self) {
        self.popup_menu.close();
        if self.window.is_some() {
            self.draw();
        }
        let Some(window) = self.window.as_ref().cloned() else { return };
        if let Some(path) = menu::open_pdf_dialog(&window) {
            self.start_open_path(&path);
        }
    }

    fn start_open_path(&mut self, path: &Path) {
        self.open_path_opts(path, true, true);
    }

    fn record_recent_open(&mut self, path: &Path) {
        let _ = recent::record_recent(path);
        self.recent_cache = recent::load_recent();
        self.empty_recent_hover = None;
    }

    fn open_recent_index(&mut self, idx: usize) {
        let Some(path) = self.recent_cache.get(idx).cloned() else { return };
        if !path.exists() {
            let _ = recent::remove_recent(&path);
            self.recent_cache = recent::load_recent();
            self.empty_recent_hover = None;
            self.last_error = Some(format!("File not found: {}", path.display()));
            self.update_title();
            self.request_redraw();
            return;
        }
        self.start_open_path(&path);
    }

    fn clear_recent_list(&mut self) {
        let _ = recent::clear_recent();
        self.recent_cache.clear();
        self.empty_recent_hover = None;
        self.tooltip = None;
        self.request_redraw();
    }

    fn open_path_opts(&mut self, path: &Path, restore_pos: bool, record_rec: bool) {
        let norm = tabs::normalize_path(path);
        if let Some(existing) = self.tabs.items().iter().position(|t| bookmarks::paths_equal(&t.path, &norm)) {
            if !restore_pos {
                self.tabs.items_mut()[existing].restored_lastpos = true;
            }
            let res = self.tabs.switch_to(existing);
            if res.is_ok() && record_rec {
                self.record_recent_open(&norm);
            }
            self.finish_tab_action(res);
            return;
        }
        let saved_settings = if restore_pos && self.prefs.remember_position {
            lastpos::load_lastpos_entry(&norm).and_then(|e| e.text_settings)
        } else {
            None
        };
        if should_open_text_async(path) {
            if self.active_flow_open.is_some() {
                if !self.pending_open_paths.iter().any(|p| bookmarks::paths_equal(p, &norm)) {
                    self.pending_open_paths.push_back(path.to_path_buf());
                }
                return;
            }
            self.begin_async_flow_open(path.to_path_buf(), saved_settings, restore_pos);
            return;
        }
        let res = self.tabs.open_file_with_settings(path, saved_settings);
        if res.is_ok() {
            if !restore_pos {
                if let Some(tab) = self.tabs.active_tab_mut() {
                    tab.restored_lastpos = true;
                }
            }
            if record_rec {
                self.record_recent_open(&norm);
            }
        }
        self.finish_tab_action(res);
    }

    fn begin_async_flow_open(&mut self, path: PathBuf, saved_settings: Option<TextViewSettings>, restore_pos: bool) {
        if let Some(prev) = self.active_flow_open.take() {
            prev.cancel.store(true, Ordering::Release);
        }
        let job_id = self.next_print_id;
        self.next_print_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let proxy = self.proxy.clone();
        self.active_flow_open = Some(ActiveFlowOpen { job_id, pct: 0, cancel });
        self.update_title();
        self.request_redraw();

        std::thread::spawn(move || {
            let mut last_pct = 255u8;
            let mut progress = |pct: u8| {
                if pct != last_pct {
                    last_pct = pct;
                    let _ = proxy.send_event(AppEvent::FlowOpen(FlowOpenEvent::Progress { job_id, pct }));
                }
            };
            let res = crash::guard_call(|| match text_file::read_file_head(&path) {
                _ if mobi_doc::is_mobi_path(&path) => mobi_doc::open_mobi(
                    &path,
                    saved_settings.unwrap_or_else(TextViewSettings::epub_default),
                )
                .map(LoadedFlowDoc::Boxed),
                Ok((head, _)) if zip_read::is_epub_file(&head, &path) => EpubDocument::open_with_progress(
                    &path,
                    saved_settings.unwrap_or_else(TextViewSettings::epub_default),
                    &cancel_bg,
                    &mut progress,
                )
                .map(LoadedFlowDoc::Epub),
                _ if markdown::is_markdown_path(&path) => FlowDocument::open_markdown_with_progress(
                    &path,
                    saved_settings.unwrap_or_else(TextViewSettings::markdown_default),
                    &cancel_bg,
                    &mut progress,
                )
                .map(LoadedFlowDoc::Flow),
                _ => FlowDocument::open_text_with_progress(
                    &path,
                    saved_settings.unwrap_or_else(TextViewSettings::plain_text_default),
                    &cancel_bg,
                    &mut progress,
                )
                .map(LoadedFlowDoc::Flow),
            })
            .unwrap_or_else(|p| Err(format!("Unexpected error opening document: {p}")));
            let _ = proxy.send_event(AppEvent::FlowOpen(FlowOpenEvent::Finished {
                job_id,
                path,
                restore_pos,
                result: res,
            }));
        });
    }

    fn handle_render_result(&mut self, res: render_worker::RenderResult) {
        if res.is_thumb {
            let Some(tab) = self.tabs.active_tab() else { return };
            if res.doc_id != tab.id {
                return;
            }
            if let Some(grid) = &mut self.thumb_grid {
                grid.pending.remove(&res.page);
                if let render_worker::RenderOutcome::Ok(bmp) = res.outcome {
                    grid.thumbs.insert(res.page, thumb_grid::ThumbBitmap { w: bmp.w, h: bmp.h, rgb: bmp.rgb });
                    self.request_redraw();
                }
            }
            return;
        }
        self.pending_sharp_pages.remove(&res.page);
        let Some(tab) = self.tabs.active_tab() else { return };
        if res.doc_id != tab.id || res.rotation != tab.rotation {
            return;
        }
        let stale = res.generation != self.render_generation;
        match res.outcome {
            render_worker::RenderOutcome::Ok(bmp) => {
                // Always accept if the page has no bitmap yet; otherwise ignore stale generations.
                let has_any = self.cached_regions.iter().any(|r| r.page_index == res.page);
                if stale && has_any {
                    self.request_redraw();
                    return;
                }
                self.cached_regions.retain(|r| r.page_index != res.page);
                self.cached_regions.push(PageRegion {
                    page_index: res.page,
                    x: res.region.x,
                    y: res.region.y,
                    width: bmp.w,
                    height: bmp.h,
                    scale: res.scale,
                    rotation: res.rotation,
                    rgb: bmp.rgb,
                });
                // Free the tiny fallback preview as soon as the sharp region arrives.
                self.page_previews.retain(|p| p.page_index != res.page);
                // Memory efficiency: evict off-screen cached regions once new sharp content arrives.
                if let (Some(w), Some(layout)) = (&self.window, &self.layout) {
                    let (_, pdf_h) = self.viewport_size(w);
                    let (wy0, wy1) = visible_doc_span(pdf_h, layout.total_height, tab.scroll_y);
                    let vis: Vec<usize> = layout.visible_pages(wy0, wy1).iter().map(|p| p.page_index).collect();
                    self.cached_regions.retain(|r| vis.contains(&r.page_index));
                    self.page_previews.retain(|p| vis.contains(&p.page_index));
                }
                self.request_redraw();
            }
            render_worker::RenderOutcome::Cancelled => {
                // Only trigger a repaint if this page has no newer pending job at the current generation.
                let has_current_pending = self
                    .pending_sharp_pages
                    .get(&res.page)
                    .is_some_and(|&(g, _)| g == self.render_generation);
                if !stale && !has_current_pending {
                    self.request_redraw();
                }
            }
            render_worker::RenderOutcome::Failed(msg) => {
                if !stale {
                    self.last_error = Some(msg);
                    self.update_title();
                    self.request_redraw();
                }
            }
        }
    }

    fn handle_flow_open_event(&mut self, event: FlowOpenEvent) {
        match event {
            FlowOpenEvent::Progress { job_id, pct } => {
                if let Some(job) = &mut self.active_flow_open {
                    if job.job_id == job_id && job.pct != pct {
                        job.pct = pct;
                        self.update_title();
                        self.request_redraw();
                    }
                }
            }
            FlowOpenEvent::Finished { job_id, path, restore_pos, result } => {
                let cancelled = self.active_flow_open.as_ref().is_some_and(|j| j.job_id == job_id && j.cancel.load(Ordering::Relaxed));
                if self.active_flow_open.as_ref().is_some_and(|j| j.job_id == job_id) {
                    self.active_flow_open = None;
                }
                if cancelled {
                    self.update_title();
                    self.request_redraw();
                    return;
                }
                let res = match result {
                    Ok(doc) => self.tabs.open_loaded_doc(&path, doc.into_boxed()),
                    Err(err) => Err(err),
                };
                if res.is_ok() {
                    if !restore_pos {
                        if let Some(tab) = self.tabs.active_tab_mut() {
                            tab.restored_lastpos = true;
                        }
                    }
                    self.record_recent_open(&path);
                }
                self.finish_tab_action(res);
                if let Some(next) = self.pending_open_paths.pop_front() {
                    self.open_path_opts(&next, true, true);
                }
            }
        }
    }

    fn refresh_view(&mut self) {
        self.last_error = None;
        self.clamp_scroll_and_page();
        self.update_title();
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn handle_sidebar_rename_key(&mut self, event: &KeyEvent, ctrl: bool) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.sidebar.cancel_rename();
                self.request_redraw();
            }
            Key::Named(NamedKey::Enter) => {
                if let Some((key, new_heading)) = self.sidebar.finish_rename() {
                    let save_res = match key {
                        SidebarRowKey::Bookmark(idx) => {
                            if let Some(tab) = self.tabs.active_tab_mut() {
                                if let Some(bm) = tab.bookmarks.get_mut(idx) {
                                    bm.heading = new_heading;
                                }
                                bookmarks::save_bookmarks_for_doc(&tab.path, &tab.bookmarks)
                            } else {
                                Ok(())
                            }
                        }
                        SidebarRowKey::Favourite(idx) => {
                            if let Some(fav) = self.sidebar.favourites.get_mut(idx) {
                                fav.heading = new_heading;
                            }
                            bookmarks::save_favourites(&self.sidebar.favourites)
                        }
                        SidebarRowKey::Outline(_) => Ok(()),
                    };
                    if let Err(err) = save_res {
                        self.last_error = Some(err);
                        self.update_title();
                    }
                }
                self.request_redraw();
            }
            _ => {
                if let Some((_, ref mut input)) = self.sidebar.rename {
                    let res = input.handle_key(event, ctrl);
                    if res.redraw {
                        self.request_redraw();
                    }
                }
            }
        }
    }

    fn start_sidebar_rename(&mut self) {
        if !self.sidebar.open {
            return;
        }
        let Some(key) = self.sidebar.selected else { return };
        let current = match key {
            SidebarRowKey::Bookmark(idx) => self.tabs.active_tab().and_then(|t| t.bookmarks.get(idx)).map(|b| b.heading.clone()),
            SidebarRowKey::Favourite(idx) => self.sidebar.favourites.get(idx).map(|f| f.heading.clone()),
            SidebarRowKey::Outline(_) => None,
        };
        if let Some(heading) = current {
            if self.sidebar.start_rename(key, &heading) {
                self.request_redraw();
            }
        }
    }

    fn delete_selected_sidebar_item(&mut self) {
        if !self.sidebar.open {
            return;
        }
        let Some(key) = self.sidebar.selected else { return };
        self.sidebar.cancel_rename();
        let (next_sel, save_res) = match key {
            SidebarRowKey::Bookmark(idx) => {
                let Some(tab) = self.tabs.active_tab_mut() else { return };
                if idx < tab.bookmarks.len() {
                    tab.bookmarks.remove(idx);
                }
                let res = bookmarks::save_bookmarks_for_doc(&tab.path, &tab.bookmarks);
                let sel = (!tab.bookmarks.is_empty()).then(|| SidebarRowKey::Bookmark(idx.min(tab.bookmarks.len() - 1)));
                (sel, res)
            }
            SidebarRowKey::Favourite(idx) => {
                if idx < self.sidebar.favourites.len() {
                    self.sidebar.favourites.remove(idx);
                }
                let has_doc_fav = self
                    .tabs
                    .active_tab()
                    .is_some_and(|t| self.sidebar.favourites.iter().any(|f| bookmarks::paths_equal(&f.path, &t.path)));
                if let Some(tab) = self.tabs.active_tab_mut() {
                    tab.has_file_favourite = has_doc_fav;
                }
                let len = self.sidebar.favourites.len();
                let sel = (len > 0).then(|| SidebarRowKey::Favourite(idx.min(len - 1)));
                (sel, bookmarks::save_favourites(&self.sidebar.favourites))
            }
            SidebarRowKey::Outline(_) => return,
        };
        self.sidebar.selected = next_sel;
        if let Err(err) = save_res {
            self.last_error = Some(err);
            self.update_title();
        }
        self.clamp_sidebar_scroll();
        self.request_redraw();
    }

    fn handle_sidebar_left_press(&mut self, cx: f64, cy: f64) -> bool {
        let Some(window) = self.window.as_ref().cloned() else { return false };
        let Some(sl) = self.sidebar_layout(&window) else { return false };
        if sl.is_on_resize_edge(cx, cy) {
            self.sidebar.cancel_rename();
            self.sidebar.resizing = true;
            self.eat_release = true;
            self.set_cursor_icon(CursorIcon::EwResize);
            return true;
        }
        let hit = {
            let active_path = self.tabs.active_tab().map(|t| t.path.as_path());
            let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
            sidebar::hit_test(&sl, &self.sidebar, active_path, bms, cx, cy)
        };
        match hit {
            SidebarHit::Outside => {
                self.sidebar_focused = false;
                if self.sidebar.cancel_rename() {
                    self.request_redraw();
                }
                false
            }
            SidebarHit::Close => {
                self.toggle_sidebar();
                return true;
            }
            SidebarHit::Tab(tab) => {
                self.sidebar_focused = true;
                if self.sidebar.switch_tab(tab) {
                    self.ensure_sidebar_tab_data();
                } else {
                    self.sidebar.cancel_rename();
                }
                self.request_redraw();
                true
            }
            SidebarHit::ToggleSection(id) => {
                self.sidebar_focused = true;
                self.sidebar.cancel_rename();
                self.sidebar.toggle_section(id);
                self.clamp_sidebar_scroll();
                self.request_redraw();
                true
            }
            SidebarHit::ToggleOtherFile(key) => {
                self.sidebar_focused = true;
                self.sidebar.cancel_rename();
                self.sidebar.toggle_other_file(key);
                self.clamp_sidebar_scroll();
                self.request_redraw();
                true
            }
            SidebarHit::ToggleOutline(idx) => {
                self.sidebar_focused = true;
                self.sidebar.selected = Some(SidebarRowKey::Outline(idx));
                if let Some(doc) = self.tabs.active_tab().and_then(|t| t.document.as_deref()) {
                    if let Err(err) = crash::guard_call(|| sidebar::toggle_outline_node(&mut self.sidebar, idx, doc)) {
                        self.fail_active_tab(err);
                        return true;
                    }
                }
                self.clamp_sidebar_scroll();
                self.request_redraw();
                true
            }
            SidebarHit::Bookmark(v_idx, idx) => self.click_sidebar_item(&sl, SidebarRowKey::Bookmark(idx), v_idx, cx),
            SidebarHit::Outline(v_idx, idx) => self.click_sidebar_item(&sl, SidebarRowKey::Outline(idx), v_idx, cx),
            SidebarHit::Favourite(v_idx, idx) => self.click_sidebar_item(&sl, SidebarRowKey::Favourite(idx), v_idx, cx),
            SidebarHit::Background => {
                self.sidebar_focused = true;
                self.sidebar.cancel_rename();
                self.request_redraw();
                true
            }
        }
    }

    fn click_sidebar_item(&mut self, sl: &SidebarLayout, key: SidebarRowKey, v_idx: usize, cx: f64) -> bool {
        self.sidebar_focused = true;
        if let Some((ren_key, ref mut input)) = self.sidebar.rename {
            if ren_key == key {
                let rr = sl.row_rect(v_idx, self.sidebar.scroll_y);
                let ir = RectPx { x: rr.x + 6, y: rr.y + 2, w: rr.w.saturating_sub(12), h: rr.h.saturating_sub(4) };
                input.click(cx, ir, sl.scale, self.text.as_mut());
                self.request_redraw();
                return true;
            }
            self.sidebar.cancel_rename();
        }
        let now = Instant::now();
        let is_double = self
            .last_sidebar_click
            .is_some_and(|(t, k)| k == key && now.duration_since(t).as_millis() <= 500);
        self.last_sidebar_click = Some((now, key));
        self.sidebar.selected = Some(key);
        if is_double && !matches!(key, SidebarRowKey::Outline(_)) {
            self.start_sidebar_rename();
            return true;
        }
        let jump = {
            let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
            sidebar::jump_for_key(&self.sidebar, bms, key)
        };
        match jump {
            SidebarJump::Page { page, offset_pt } => self.jump_to_page_offset(page, offset_pt),
            SidebarJump::File { path, page, offset_pt } => self.open_favourite_target(&path, page, offset_pt),
            SidebarJump::None => self.request_redraw(),
        }
        true
    }

    fn open_favourite_target(&mut self, path: &Path, page: usize, offset_pt: f32) {
        if !path.exists() {
            self.last_error = Some(format!("File not found: {}", path.display()));
            self.update_title();
            self.request_redraw();
            return;
        }
        let already_active = self.tabs.active_tab().is_some_and(|t| bookmarks::paths_equal(&t.path, path));
        if !already_active {
            self.open_path_opts(path, false, true);
            let now_active = self.tabs.active_tab().is_some_and(|t| bookmarks::paths_equal(&t.path, path));
            if !now_active {
                return;
            }
        }
        self.jump_to_page_offset(page, offset_pt);
    }

    fn handle_sidebar_right_press(&mut self, cx: f64, cy: f64) -> bool {
        let Some(window) = self.window.as_ref().cloned() else { return false };
        let Some(sl) = self.sidebar_layout(&window) else { return false };
        if !sl.rect.contains(cx, cy) {
            return false;
        }
        let hit = {
            let active_path = self.tabs.active_tab().map(|t| t.path.as_path());
            let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
            sidebar::hit_test(&sl, &self.sidebar, active_path, bms, cx, cy)
        };
        let (key, anchor) = match hit {
            SidebarHit::Bookmark(_, idx) => (SidebarRowKey::Bookmark(idx), MenuAnchor::SidebarBookmark),
            SidebarHit::Favourite(_, idx) => (SidebarRowKey::Favourite(idx), MenuAnchor::SidebarFavourite),
            _ => return true,
        };
        self.sidebar.cancel_rename();
        self.sidebar_focused = true;
        self.sidebar.selected = Some(key);
        self.open_menu_at(anchor, cx.round() as i32, cy.round() as i32);
        self.eat_release = true;
        true
    }

    fn finish_tab_action(&mut self, res: Result<(), String>) {
        self.popup_menu.close();
        self.tool_panel.close();
        self.tooltip = None;
        self.recolor_target = None;
        self.eat_release = false;
        self.page_box.cancel();
        self.ink_drag = None;
        self.thumb_grid = None;
        self.split_view = None;
        self.forms.clear_all();
        self.render_generation = self.render_generation.wrapping_add(1);
        self.pending_sharp_pages.clear();
        self.render_queue.cancel_thumbs();
        self.render_queue.cancel_all_for_new_gen(self.render_generation);
        if self.tabs.is_empty() || self.tabs.active_tab().is_some_and(|t| !t.supports_annotations) {
            self.marker_mode = false;
            self.pen_mode = false;
        }
        match res {
            Ok(()) => {
                self.cached_regions.clear();
                self.page_previews.clear();
                self.page_texts.clear();
                self.drag_state = None;
                self.sync_sidebar_for_active_doc();
                self.update_cursor_icon();
                self.rebuild_layout();
                self.restore_active_lastpos();
                self.refresh_view();
                self.check_and_restore_recovery();
                if self.tabs.is_empty() {
                    self.recent_cache = recent::load_recent();
                } else {
                    self.ui_scratch_buf = Vec::new();
                }
            }
            Err(err) => {
                if self.tabs.is_empty() {
                    self.recent_cache = recent::load_recent();
                } else {
                    self.ui_scratch_buf = Vec::new();
                }
                self.sync_sidebar_for_active_doc();
                self.last_error = Some(err);
                self.update_title();
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
        }
    }

    fn switch_tab(&mut self, index: usize) {
        self.close_note_editor();
        if index == self.tabs.active_index() || index >= self.tabs.len() {
            return;
        }
        self.cached_regions.clear();
        self.layout = None;
        let res = self.tabs.switch_to(index);
        self.finish_tab_action(res);
    }

    fn confirm_can_close_tab(&mut self, index: usize) -> bool {
        if index == self.tabs.active_index() {
            self.close_note_editor();
        }
        let Some((dirty, title)) = self.tabs.items().get(index).map(|t| {
            let d = t.annots.is_dirty() || (index == self.tabs.active_index() && self.forms.is_dirty());
            (d, t.title.clone())
        }) else {
            return true;
        };
        if !dirty {
            return true;
        }
        if index != self.tabs.active_index() {
            self.switch_tab(index);
            self.draw();
        }
        let Some(window) = self.window.as_ref().cloned() else { return true };
        match menu::confirm_close_dirty(&window, &title) {
            CloseConfirm::Discard => {
                if let Some(t) = self.tabs.items().get(index) {
                    recovery::delete_recovery(&t.path);
                }
                true
            }
            CloseConfirm::Save => self.save_active_tab(false),
            CloseConfirm::Cancel => false,
        }
    }

    fn save_active_tab(&mut self, save_as: bool) -> bool {
        if self.tabs.active_tab().is_some_and(|t| !t.supports_annotations) {
            return false;
        }
        self.close_note_editor();
        let Some(window) = self.window.as_ref().cloned() else { return false };
        let Some((orig_path, is_dirty, expected_pages)) = self
            .tabs
            .active_tab()
            .filter(|t| t.document.is_some())
            .map(|t| (t.path.clone(), t.annots.is_dirty() || self.forms.is_dirty(), t.page_sizes.len()))
        else {
            return false;
        };
        if !save_as && !is_dirty {
            return true;
        }

        let dest_path = if save_as {
            let Some(chosen) = menu::save_pdf_dialog(&window, &orig_path) else { return false };
            chosen
        } else {
            orig_path.clone()
        };

        if let Some(msg) = check_readonly_target(&dest_path) {
            return self.handle_unwritable_save(&window, save_as, &msg);
        }

        let Some(tmp_guard) = create_temp_guard(&dest_path) else {
            self.show_error_modal("Could not prepare temporary file path.");
            return false;
        };
        self.forms.sync_active_text();
        let save_res = self
            .tabs
            .active_tab()
            .and_then(|t| {
                t.document.as_deref().map(|d| {
                    crash::guard_call(|| {
                        if self.forms.is_dirty() {
                            d.save_with_forms(t.annots.items(), &self.forms.fields, &tmp_guard.0)
                        } else {
                            d.save_incremental_to_temp(t.annots.items(), &tmp_guard.0)
                        }
                    })
                })
            })
            .unwrap_or_else(|| Ok(Err("No active document.".to_string())))
            .unwrap_or_else(Err);
        let annotated_pages = match save_res {
            Ok(pages) => pages,
            Err(err) => {
                self.show_error_modal(&err);
                return false;
            }
        };

        if let Err(err) = hayro_backend::verify_saved_pdf(&tmp_guard.0, expected_pages, &annotated_pages) {
            menu::show_error_dialog(&window, &format!("Verification failed; original file untouched.\n{err}"));
            return false;
        }

        self.finalize_atomic_save(&window, save_as, &orig_path, &dest_path, tmp_guard)
    }

    fn finalize_atomic_save(
        &mut self,
        window: &Window,
        save_as: bool,
        orig_path: &Path,
        dest_path: &Path,
        mut tmp_guard: TempFileGuard,
    ) -> bool {
        let replacing_orig = !save_as || tabs::normalize_path(dest_path) == *orig_path;
        let saved_view = self.tabs.active_tab().map(|t| (t.page, t.zoom_percent, t.rotation, t.scroll_x, t.scroll_y));
        if replacing_orig {
            self.cached_regions.clear();
            self.page_texts.clear();
            self.layout = None;
            if let Some(tab) = self.tabs.active_tab_mut() {
                if let Some(mut find) = tab.find.take() {
                    find.cancel_search();
                }
                let doc_id = tab.id;
                tab.document = None;
                self.render_queue.drop_doc(doc_id);
                if let Ok(mut docs) = self.render_docs.lock() {
                    docs.remove(&doc_id);
                }
            }
            // Give the render worker a brief moment to release any mmap handle.
            std::thread::sleep(std::time::Duration::from_millis(25));
        }

        if let Err(err) = menu::replace_file_atomic(&tmp_guard.0, dest_path) {
            if replacing_orig {
                if let Ok(doc) = open_hayro_doc(orig_path) {
                    if let Some(tab) = self.tabs.active_tab_mut() {
                        tab.document = Some(doc);
                    }
                    self.rebuild_layout();
                    self.request_redraw();
                }
            }
            return self.handle_unwritable_save(window, save_as, &err);
        }
        tmp_guard.disarm();

        let new_doc = match open_hayro_doc(dest_path) {
            Ok(d) => d,
            Err(err) => {
                self.show_error_modal(&format!("Saved, but reload failed: {err}"));
                return false;
            }
        };
        self.apply_reloaded_saved_doc(dest_path, new_doc, saved_view);
        self.record_recent_open(dest_path);
        if replacing_orig {
            recovery::delete_recovery(orig_path);
        }
        recovery::delete_recovery(dest_path);
        self.sync_recovery_ticker();
        true
    }

    fn reload_active_tab(&mut self) {
        let Some((path, saved_view, text_settings)) = self.tabs.active_tab().map(|t| {
            (t.path.clone(), (t.page, t.zoom_percent, t.rotation, t.scroll_x, t.scroll_y), t.text_settings)
        }) else {
            return;
        };
        if !self.confirm_can_close_tab(self.tabs.active_index()) {
            return;
        }
        // Drop the current document/mapping first so the file reloads cleanly from disk.
        self.cached_regions.clear();
        self.page_previews.clear();
        self.page_texts.clear();
        self.layout = None;
        if let Some(tab) = self.tabs.active_tab_mut() {
            if let Ok(mut docs) = self.render_docs.lock() {
                docs.remove(&tab.id);
            }
            self.render_queue.drop_doc(tab.id);
            if let Some(mut find) = tab.find.take() {
                find.cancel_search();
            }
            tab.document = None;
        }
        match crash::guard_call(|| open_viewer_doc(&path, text_settings)) {
            Ok(Ok(new_doc)) => {
                self.apply_reloaded_saved_doc(&path, new_doc, Some(saved_view));
            }
            Ok(Err(err)) | Err(err) => {
                if let Some(w) = &self.window {
                    self.show_error_modal(&format!("Could not reload file:\n{err}"));
                }
                self.fail_active_tab(err);
            }
        }
    }

    fn apply_reloaded_saved_doc(
        &mut self,
        dest_path: &Path,
        new_doc: Box<dyn Document>,
        saved_view: Option<(usize, u32, u16, i64, i64)>,
    ) {
        self.cached_regions.clear();
        self.page_texts.clear();
        self.layout = None;
        self.forms.clear_all();
        self.render_generation = self.render_generation.wrapping_add(1);
        self.pending_sharp_pages.clear();
        self.render_queue.cancel_all_for_new_gen(self.render_generation);
        if let Some(sv) = &mut self.split_view {
            sv.right_region = None;
        }
        if let Some(tab) = self.tabs.active_tab_mut() {
            if let Ok(mut docs) = self.render_docs.lock() {
                docs.remove(&tab.id);
            }
            self.render_queue.drop_doc(tab.id);
            let count = new_doc.page_count();
            tab.page_sizes = (0..count).map(|p| new_doc.page_size(p, 0)).collect();
            tab.has_outline = new_doc.has_outline();
            tab.document = Some(new_doc);
            tab.path = tabs::normalize_path(dest_path);
            tab.title = tabs::file_title(dest_path);
            tab.bookmarks = bookmarks::load_bookmarks_for_doc(&tab.path);
            tab.has_file_favourite = bookmarks::has_favourite_for_doc(&tab.path);
            tab.annots.clear_all();
            tab.selected_annot = None;
            tab.selection = None;
            if let Some((page, zoom, rot, sx, sy)) = saved_view {
                tab.page = page.min(count.saturating_sub(1));
                tab.zoom_percent = zoom;
                tab.rotation = rot;
                tab.scroll_x = sx;
                tab.scroll_y = sy;
            }
        }
        self.sync_sidebar_for_active_doc();
        self.rebuild_layout();
        self.clamp_scroll_and_page();
        self.update_title();
        self.request_redraw();
    }

    fn handle_unwritable_save(&mut self, window: &Window, save_as: bool, msg: &str) -> bool {
        if !save_as && menu::ask_save_as_instead(window, msg) {
            self.save_active_tab(true)
        } else {
            if save_as {
                self.show_error_modal(msg);
            }
            false
        }
    }

    fn request_exit(&mut self, event_loop: &ActiveEventLoop) {
        for i in 0..self.tabs.len() {
            if !self.confirm_can_close_tab(i) {
                return;
            }
        }
        if self.prefs.remember_position {
            self.save_all_exit_lastpos();
        }
        if self.prefs.reopen_session {
            self.save_session_on_exit();
        }
        if let Some(job) = &self.active_print {
            job.cancel.store(true, Ordering::Release);
        }
        if let Some(job) = &self.active_extract {
            job.cancel.store(true, Ordering::Release);
        }
        event_loop.exit();
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || !self.confirm_can_close_tab(index) {
            return;
        }
        if self.prefs.remember_position {
            self.save_tab_lastpos(index);
        }
        if index == self.tabs.active_index() {
            self.cached_regions.clear();
            self.layout = None;
        }
        if let Some(tab) = self.tabs.items().get(index) {
            let closed_id = tab.id;
            self.render_queue.drop_doc(closed_id);
            if let Ok(mut docs) = self.render_docs.lock() {
                docs.remove(&closed_id);
            }
        }
        let res = self.tabs.close_tab(index);
        self.finish_tab_action(res);
    }

    fn build_tab_lastpos(&self, index: usize) -> Option<lastpos::LastPosEntry> {
        let tab = self.tabs.items().get(index)?;
        if tab.never_loaded() {
            return None;
        }
        let is_active = index == self.tabs.active_index();
        let (chapter, char_offset) = if tab.text_settings.is_some() {
            let pos = if is_active {
                let (pg, off_pt) = self.current_page_offset_pt();
                tab.document
                    .as_deref()
                    .and_then(|d| d.page_pos_at(pg, off_pt))
                    .or(tab.last_flow_pos)
            } else {
                tab.last_flow_pos
            };
            match pos {
                Some((ch, off)) => (ch, Some(off)),
                None => (0, None),
            }
        } else {
            (0, None)
        };
        Some(lastpos::LastPosEntry {
            path: tab.path.clone(),
            chapter,
            char_offset,
            page: tab.page,
            zoom_percent: tab.zoom_percent,
            rotation: tab.rotation,
            continuous: tab.continuous,
            book_view: tab.book_view,
            cover_alone: tab.cover_alone,
            scroll_x: tab.scroll_x,
            scroll_y: tab.scroll_y,
            text_settings: tab.text_settings,
            has_layout_prefs: true,
        })
    }

    fn save_tab_lastpos(&self, index: usize) {
        if let Some(entry) = self.build_tab_lastpos(index) {
            let _ = lastpos::save_lastpos_entries(&[entry]);
        }
    }

    fn save_all_exit_lastpos(&self) {
        let entries: Vec<lastpos::LastPosEntry> = (0..self.tabs.len())
            .filter_map(|i| self.build_tab_lastpos(i))
            .collect();
        let _ = lastpos::save_lastpos_entries(&entries);
    }

    fn save_session_on_exit(&self) {
        let paths: Vec<PathBuf> = self.tabs.items().iter().map(|t| t.path.clone()).collect();
        let _ = session::save_session(self.tabs.active_index(), &paths);
    }

    fn restore_active_lastpos(&mut self) {
        let entry = {
            let Some(tab) = self.tabs.active_tab_mut() else { return };
            if tab.restored_lastpos {
                return;
            }
            tab.restored_lastpos = true;
            if !self.prefs.remember_position {
                return;
            }
            let Some(entry) = lastpos::load_lastpos_entry(&tab.path) else { return };
            if entry.has_layout_prefs {
                tab.zoom_percent = entry.zoom_percent;
                tab.rotation = entry.rotation;
                tab.continuous = entry.continuous;
                tab.book_view = entry.book_view;
                tab.cover_alone = entry.cover_alone;
            }
            entry
        };

        if let Some(wanted) = entry.text_settings {
            let needs_repag = self
                .tabs
                .active_tab()
                .and_then(|t| t.text_settings)
                .is_some_and(|cur| cur != wanted);
            if needs_repag {
                if let Some(Ok(Some(new_doc))) = self
                    .tabs
                    .active_tab()
                    .and_then(|t| t.document.as_deref())
                    .map(|d| crash::guard_call(|| d.repaginate_doc(wanted)))
                    .transpose()
                    .ok()
                    .flatten()
                {
                    let cnt = new_doc.page_count().max(1);
                    let new_sizes = (0..cnt).map(|p| new_doc.page_size(p, 0)).collect();
                    if let Some(tab) = self.tabs.active_tab_mut() {
                        bookmarks::remap_bookmarks_for_doc(&mut tab.bookmarks, new_doc.as_ref());
                        tab.text_settings = Some(wanted);
                        tab.page_sizes = new_sizes;
                        tab.document = Some(new_doc);
                    }
                    self.cached_regions.clear();
                    self.page_texts.clear();
                }
            }
        }

        let flow_target = entry.char_offset.and_then(|off| {
            self.tabs
                .active_tab()
                .and_then(|t| t.document.as_deref())
                .and_then(|d| d.page_for_pos(entry.chapter, off))
        });

        self.rebuild_layout();
        if let Some((pg, y_pt)) = flow_target {
            self.jump_to_page_offset(pg, y_pt);
            if entry.has_layout_prefs {
                if let Some(tab) = self.tabs.active_tab_mut() {
                    tab.scroll_x = entry.scroll_x;
                }
                self.clamp_scroll_and_page();
            }
        } else if entry.has_layout_prefs {
            if let Some(tab) = self.tabs.active_tab_mut() {
                let max_p = tab.page_sizes.len().saturating_sub(1);
                tab.page = entry.page.min(max_p);
                tab.scroll_x = entry.scroll_x;
                tab.scroll_y = entry.scroll_y;
            }
            self.clamp_scroll_and_page();
        }
    }

    fn toggle_remember_position(&mut self) {
        self.prefs.remember_position = !self.prefs.remember_position;
        let _ = lastpos::save_prefs(&self.prefs);
        self.request_redraw();
    }

    fn toggle_reopen_session(&mut self) {
        self.prefs.reopen_session = !self.prefs.reopen_session;
        let _ = lastpos::save_prefs(&self.prefs);
        self.request_redraw();
    }

    fn handle_key(&mut self, event_loop: &ActiveEventLoop, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        #[cfg(feature = "memstats")]
        if self.modifiers.control_key()
            && self.modifiers.alt_key()
            && !self.modifiers.shift_key()
            && matches!(event.physical_key, winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyM))
        {
            self.dump_memstats("ctrl_alt_m");
            return;
        }
        if let Some(mut sp) = self.settings_panel.take() {
            let ev = sp.on_key(
                &event,
                self.modifiers.control_key(),
                self.modifiers.shift_key(),
                &mut self.prefs,
            );
            match ev {
                SettingsEvent::Closed | SettingsEvent::Outside => {
                    let _ = lastpos::save_prefs(&self.prefs);
                    self.request_redraw();
                }
                SettingsEvent::Changed => {
                    let _ = lastpos::save_prefs(&self.prefs);
                    self.settings_panel = Some(sp);
                    self.request_redraw();
                }
                SettingsEvent::Redraw => {
                    self.settings_panel = Some(sp);
                    self.request_redraw();
                }
                SettingsEvent::Handled => {
                    self.settings_panel = Some(sp);
                }
            }
            return;
        }
        if self.popup_menu.is_open() {
            self.handle_menu_key(event_loop, &event);
            return;
        }
        if self.shortcuts_panel.is_some() {
            self.handle_shortcuts_key(&event);
            return;
        }
        if self.extract_panel.is_some() {
            self.handle_extract_panel_key(&event);
            return;
        }
        if self.note_editor.is_some() {
            self.handle_note_editor_key(&event);
            return;
        }
        if self.tool_panel.is_open() && matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            self.tool_panel.close();
            self.tooltip = None;
            self.request_redraw();
            return;
        }
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        let alt = self.modifiers.alt_key();
        if self.page_box.focused {
            self.handle_page_box_key(&event, ctrl);
            return;
        }
        if self.sidebar.rename.is_some() {
            self.handle_sidebar_rename_key(&event, ctrl);
            return;
        }
        if self.tabs.active_tab().is_some_and(|t| t.find.as_ref().is_some_and(|f| f.input.focused)) {
            self.handle_find_input_key(event_loop, &event, ctrl, shift, alt);
            return;
        }
        if self.forms.active_field.is_some() {
            self.handle_form_input_key(&event, ctrl, shift);
            return;
        }
        if let Some(action) = keys::lookup(&self.key_bindings, &event.logical_key, event.physical_key, ctrl, shift, alt) {
            self.run_action(event_loop, action);
        }
    }

    fn open_shortcuts_panel(&mut self) {
        self.close_note_editor();
        self.popup_menu.close();
        self.tool_panel.close();
        self.clear_bar_hovers();
        self.tooltip = None;
        self.recolor_target = None;
        self.page_box.cancel();
        self.blur_find_input();
        self.extract_panel = None;
        self.shortcuts_panel = Some(ShortcutsPanel::new());
        self.request_redraw();
    }

    fn open_extract_panel(&mut self) {
        if self.tabs.is_empty()
            || self.active_extract.is_some()
            || self.tabs.active_tab().is_some_and(|t| !t.supports_annotations)
        {
            return;
        }
        self.close_note_editor();
        self.popup_menu.close();
        self.tool_panel.close();
        self.clear_bar_hovers();
        self.tooltip = None;
        self.recolor_target = None;
        self.page_box.cancel();
        self.blur_find_input();
        self.shortcuts_panel = None;

        let Some(window) = self.window.as_ref().cloned() else { return };
        let Some(tab) = self.tabs.active_tab() else { return };
        if let Some(data) = tab.document.as_deref().and_then(|d| d.pdf_data()) {
            if let Err(err) = pdf_extract::check_not_encrypted(data.as_ref()) {
                self.show_error_modal(&err);
                return;
            }
        }
        self.extract_panel = Some(ExtractPanel::new(tab.page, tab.page_sizes.len(), tab.annots.is_dirty() || self.forms.is_dirty()));
        self.request_redraw();
    }

    fn sync_note_editor_live(&mut self, ed: &NoteEditor) {
        if let Some(tab) = self.tabs.active_tab_mut() {
            if let Some(a) = tab.annots.items_mut().iter_mut().find(|a| a.id == ed.annot_id && a.state != AnnotState::Deleted) {
                a.kind = ed.kind;
                a.note_text = ed.area.text.clone();
                a.color = ed.color;
                a.note_size = ed.note_size;
                a.text_color = ed.text_color;
                a.no_fill = ed.no_fill;
                a.no_border = ed.no_border;
                a.font_size = ed.font_size;
                if a.kind == AnnotKind::TextBox {
                    let auto_h = measure_textbox_height_pt(&a.note_text, a.box_size.0, a.font_size);
                    if auto_h > a.box_size.1 {
                        a.box_size.1 = auto_h;
                    }
                }
            }
        }
    }

    fn close_note_editor(&mut self) -> Option<u64> {
        let ed = self.note_editor.take()?;
        let id = ed.annot_id;
        if !ed.area.read_only {
            self.sync_note_editor_live(&ed);
            if let Some(tab) = self.tabs.active_tab_mut() {
                tab.annots.finish_note_snapshot_edit(id, ed.is_new_draft, ed.old_snapshot);
                if tab.annots.get(id).is_none() && tab.selected_annot == Some(id) {
                    tab.selected_annot = None;
                }
            }
            self.update_title();
        }
        Some(id)
    }

    fn open_note_editor_for(&mut self, id: u64) {
        if self.note_editor.as_ref().is_some_and(|e| e.annot_id == id) {
            return;
        }
        self.close_note_editor();
        self.clear_bar_hovers();
        let Some(tab) = self.tabs.active_tab() else { return };
        let Some(a) = tab.annots.get(id) else { return };
        if !a.kind.is_note_like() {
            return;
        }
        let read_only = a.is_saved() && !self.edit_saved_marks;
        self.note_editor = Some(NoteEditor::from_annot(a, false, read_only));
        self.request_redraw();
    }

    fn add_note_from_action(&mut self) {
        self.add_note_like_from_action(AnnotKind::Note);
    }

    fn add_note_like_from_action(&mut self, kind: AnnotKind) {
        let Some(w) = self.window.as_ref().cloned() else { return };
        if self.tabs.is_empty() {
            return;
        }
        if let Some((p, px, py)) = self.screen_to_page(self.cursor_pos.0, self.cursor_pos.1, false) {
            self.add_note_like_at(kind, p, (px, py));
            return;
        }
        let size = w.inner_size();
        let (tab_h, tool_h, find_h) = self.top_bars(&w, size.height);
        let top_off = tab_h + tool_h + find_h;
        let doc_x = self.doc_origin_x(&w);
        let mx = (doc_x + size.width.saturating_sub(doc_x) / 2) as f64;
        let my = (top_off + size.height.saturating_sub(top_off) / 2) as f64;
        if let Some((p, px, py)) = self.screen_to_page(mx, my, true) {
            self.add_note_like_at(kind, p, (px, py));
        } else if let Some(tab) = self.tabs.active_tab() {
            if let Some(&(bw, bh)) = tab.page_sizes.get(tab.page) {
                self.add_note_like_at(kind, tab.page, (bw * 0.5, bh * 0.5));
            }
        }
    }

    fn add_note_like_at(&mut self, kind: AnnotKind, page: usize, pos: (f32, f32)) {
        if kind == AnnotKind::TextBox {
            self.add_textbox_at(page, pos);
        } else {
            self.add_note_at(page, pos);
        }
    }

    fn add_textbox_at(&mut self, page: usize, pos: (f32, f32)) {
        self.close_note_editor();
        self.popup_menu.close();
        self.tool_panel.close();
        self.clear_bar_hovers();
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        let Some(&(bw, bh)) = tab.page_sizes.get(page) else { return };
        let (box_w, box_h) = annot::DEFAULT_TEXTBOX_SIZE_PT;
        let cx = pos.0.clamp(0.0, (bw - box_w).max(0.0));
        let cy = pos.1.clamp(0.0, (bh - box_h).max(0.0));
        let fill = self.tool_colors.color_of(AnnotKind::TextBox);
        let text_col = annot::DEFAULT_TEXTBOX_TEXT;
        let font_sz = annot::DEFAULT_TEXTBOX_FONT_PT;
        let date = annot_pdf::current_pdf_date();
        let id = tab.annots.begin_new_textbox(page, (cx, cy), fill, text_col, font_sz, date.clone());
        tab.selection = None;
        tab.selected_annot = Some(id);
        if let Some(a) = tab.annots.get(id).cloned() {
            self.note_editor = Some(NoteEditor::from_annot(&a, true, false));
        }
        self.request_redraw();
    }

    fn add_note_at(&mut self, page: usize, pos: (f32, f32)) {
        self.close_note_editor();
        self.popup_menu.close();
        self.tool_panel.close();
        self.clear_bar_hovers();
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        let Some(&(bw, bh)) = tab.page_sizes.get(page) else { return };
        let note_size = self.tool_colors.note_size();
        let cx = pos.0.clamp(0.0, (bw - note_size).max(0.0));
        let cy = pos.1.clamp(0.0, (bh - note_size).max(0.0));
        let color = self.tool_colors.color_of(AnnotKind::Note);
        let date = annot_pdf::current_pdf_date();
        let id = tab.annots.begin_new_note(page, (cx, cy), note_size, color, date.clone());
        tab.selection = None;
        tab.selected_annot = Some(id);
        self.note_editor = Some(NoteEditor::new(id, true, "", color, note_size, AnnotState::New, &date, false));
        self.request_redraw();
    }

    fn note_anchor_rect(&self, annot_id: u64) -> Option<RectPx> {
        let w = self.window.as_ref()?;
        let size = w.inner_size();
        self.note_anchor_rect_for(annot_id, size.width, size.height, effective_scale(w))
    }

    fn note_anchor_rect_for(&self, annot_id: u64, ww: u32, wh: u32, ui_scale: f64) -> Option<RectPx> {
        let tab = self.tabs.active_tab()?;
        let layout = self.layout.as_ref()?;
        let a = tab.annots.get(annot_id)?;
        let pbox = layout.pages.iter().find(|p| p.page_index == a.page)?;
        let &(bw, bh) = tab.page_sizes.get(a.page)?;
        let (tab_h, tool_h, find_h) = self.top_bars_for(wh, ui_scale);
        let top_off = tab_h + tool_h + find_h;
        let pdf_h = wh.saturating_sub(top_off);
        let doc_x = self.sidebar.width_px(ww, ui_scale);
        let doc_w = ww.saturating_sub(doc_x);
        let page_x = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, pbox.left, tab.scroll_x));
        let page_y = clamp_i32(top_off as i64 + layout::doc_window_y(pdf_h, layout.total_height, tab.scroll_y) + pbox.top);
        let pdf_scale = render_scale_for(tab.zoom_percent, ui_scale);
        if a.kind == AnnotKind::TextBox {
            let b = TextBox { x: a.note_pos.0, y: a.note_pos.1, width: a.box_size.0, height: a.box_size.1 };
            let (rx, ry, rw, rh) = find::rotated_match_rect(bw, bh, b, tab.rotation, pdf_scale);
            return Some(RectPx {
                x: (page_x + rx).max(0) as u32,
                y: (page_y + ry).max(0) as u32,
                w: rw.max(1) as u32,
                h: rh.max(1) as u32,
            });
        }
        let (ax, ay, sz) = annot::note_icon_screen_box(page_x, page_y, bw, bh, tab.rotation, pdf_scale, ui_scale, a.note_pos, a.note_size);
        Some(RectPx { x: ax.max(0) as u32, y: ay.max(0) as u32, w: sz, h: sz })
    }

    fn handle_note_editor_key(&mut self, event: &KeyEvent) {
        let (Some(w), Some(mut ed)) = (self.window.as_ref().cloned(), self.note_editor.take()) else { return };
        let size = w.inner_size();
        let scale = effective_scale(&w);
        let (tab_h, tool_h, find_h) = self.top_bars(&w, size.height);
        let top_off = tab_h + tool_h + find_h;
        let anchor = self.note_anchor_rect(ed.annot_id).unwrap_or(RectPx { x: 40, y: top_off + 20, w: 22, h: 22 });
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        let alt = self.modifiers.alt_key();
        let ev = ed.on_key(event, ctrl, shift, alt, anchor, top_off, size.width, size.height, scale, self.text.as_mut());
        match ev {
            NoteEditorEvent::Close => {
                self.note_editor = Some(ed);
                self.close_note_editor();
                self.request_redraw();
            }
            NoteEditorEvent::TextChanged | NoteEditorEvent::TextBoxChanged | NoteEditorEvent::KindChanged(_) => {
                self.sync_note_editor_live(&ed);
                self.note_editor = Some(ed);
                self.request_redraw();
            }
            NoteEditorEvent::SizeChanged(sz) => {
                self.tool_colors.set_note_size(sz);
                self.sync_note_editor_live(&ed);
                self.note_editor = Some(ed);
                self.request_redraw();
            }
            NoteEditorEvent::Redraw => {
                self.note_editor = Some(ed);
                self.request_redraw();
            }
            _ => self.note_editor = Some(ed),
        }
    }

    fn save_key_bindings(&mut self) {
        if let Err(err) = keymap::save_key_bindings(&self.key_bindings) {
            self.last_error = Some(err);
            self.update_title();
        }
    }

    fn handle_shortcuts_key(&mut self, event: &KeyEvent) {
        let Some(mut panel) = self.shortcuts_panel.take() else { return };
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        let alt = self.modifiers.alt_key();
        match panel.on_key(event, ctrl, shift, alt, &mut self.key_bindings) {
            PanelEvent::Closed => self.request_redraw(),
            PanelEvent::Changed => {
                self.shortcuts_panel = Some(panel);
                self.save_key_bindings();
                self.request_redraw();
            }
            PanelEvent::Redraw => {
                self.shortcuts_panel = Some(panel);
                self.request_redraw();
            }
            PanelEvent::Handled | PanelEvent::Outside => {
                self.shortcuts_panel = Some(panel);
            }
        }
    }

    fn handle_extract_panel_key(&mut self, event: &KeyEvent) {
        let Some(mut panel) = self.extract_panel.take() else { return };
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        let alt = self.modifiers.alt_key();
        match panel.on_key(event, ctrl, shift, alt) {
            ExtractPanelEvent::Closed => self.request_redraw(),
            ExtractPanelEvent::Redraw => {
                self.extract_panel = Some(panel);
                self.request_redraw();
            }
            ExtractPanelEvent::Submit { pages, range_text, include_marks, open_after } => {
                self.request_redraw();
                self.begin_extract_job(pages, &range_text, include_marks, open_after);
            }
            ExtractPanelEvent::Handled | ExtractPanelEvent::Outside => {
                self.extract_panel = Some(panel);
            }
        }
    }

    fn handle_find_input_key(
        &mut self,
        event_loop: &ActiveEventLoop,
        event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) {
        let is_nav = !ctrl
            && !alt
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::Enter | NamedKey::F3 | NamedKey::Escape)
            );
        if is_nav {
            if let Some(action) = keys::lookup(&self.key_bindings, &event.logical_key, event.physical_key, ctrl, shift, alt) {
                self.run_action(event_loop, action);
            }
            return;
        }
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        let Some(find) = tab.find.as_mut() else { return };
        let res = find.input.handle_key(event, ctrl);
        if res.text_changed {
            self.start_find_search();
        } else if res.redraw {
            self.request_redraw();
        }
    }

    fn run_action(&mut self, event_loop: &ActiveEventLoop, action: Action) {
        let arrow = self.arrow_step();
        let page_step = self.window.as_ref().map(|w| self.viewport_size(w).1 as i32).unwrap_or(600);
        let can_text = self.tabs.active_tab().is_some_and(|t| t.supports_text);
        let can_annot = self.tabs.active_tab().is_some_and(|t| t.supports_annotations);
        match action {
            Action::ToggleToolbar => self.toggle_toolbar(),
            Action::ShowShortcuts => self.open_shortcuts_panel(),
            Action::ShowSettings => self.open_settings_panel(),
            Action::ToggleSidebar => self.toggle_sidebar(),
            Action::ToggleThumbnailGrid => self.toggle_thumbnail_grid(),
            Action::ToggleSplitView => self.toggle_split_view(),
            Action::ShowSidebarItems => self.show_sidebar_items(),
            Action::ToggleBookmark => self.toggle_current_bookmark(),
            Action::ToggleFavourite => self.toggle_current_favourite(),
            Action::RenameItem => self.start_sidebar_rename(),
            Action::Quit => self.request_exit(event_loop),
            Action::Escape => self.handle_escape(event_loop),
            Action::Find if can_text => self.open_find_bar(),
            Action::FindNext if can_text => self.step_find(true),
            Action::FindPrev if can_text => self.step_find(false),
            Action::Copy if can_text => self.copy_selection(),
            Action::SearchInBrowser if can_text => self.search_in_browser(),
            Action::AnnotateHighlight if can_annot => self.create_annotation(AnnotKind::Highlight),
            Action::AnnotateUnderline if can_annot => self.create_annotation(AnnotKind::Underline),
            Action::AnnotateStrikeOut if can_annot => self.create_annotation(AnnotKind::StrikeOut),
            Action::AnnotateSquiggly if can_annot => self.create_annotation(AnnotKind::Squiggly),
            Action::AddNote if can_annot => self.add_note_from_action(),
            Action::ToggleMarker if can_annot => self.toggle_marker_mode(),
            Action::TogglePen if can_annot => self.toggle_pen_mode(),
            Action::ToggleEditSavedMarks if can_annot => self.toggle_edit_saved_marks(),
            Action::DeleteAnnotation => {
                if self.sidebar_focused && self.sidebar.open && self.sidebar.selected.is_some() {
                    self.delete_selected_sidebar_item();
                } else if can_annot {
                    self.delete_selected_annotation();
                }
            }
            Action::Undo if can_annot => self.undo_annotation(),
            Action::Redo if can_annot => self.redo_annotation(),
            Action::Find | Action::FindNext | Action::FindPrev | Action::Copy | Action::SearchInBrowser
            | Action::AnnotateHighlight | Action::AnnotateUnderline | Action::AnnotateStrikeOut
            | Action::AnnotateSquiggly | Action::AddNote | Action::ToggleMarker | Action::TogglePen
            | Action::ToggleEditSavedMarks | Action::Undo | Action::Redo => {}
            Action::OpenFile => self.open_via_dialog(),
            Action::Reload => self.reload_active_tab(),
            Action::ClearRecent => self.clear_recent_list(),
            Action::ToggleRememberPosition => self.toggle_remember_position(),
            Action::ToggleReopenSession => self.toggle_reopen_session(),
            Action::Save if can_annot => { let _ = self.save_active_tab(false); }
            Action::SaveAs if can_annot => { let _ = self.save_active_tab(true); }
            Action::ExtractPages if can_annot => self.open_extract_panel(),
            Action::CycleReadingMode => self.cycle_reading_mode(),
            Action::ExportAnnotations if can_annot => self.export_annotations_summary(),
            Action::ExportAnnotations => {}
            Action::Save | Action::SaveAs | Action::ExtractPages => {}
            Action::Print => self.start_print(),
            Action::CloseTab => self.close_tab(self.tabs.active_index()),
            Action::NextTab | Action::PrevTab => self.switch_relative_tab(action == Action::PrevTab),
            Action::FocusPageBox => self.focus_page_box(),
            Action::FitWidth => self.fit_zoom(false),
            Action::FitPage => self.fit_zoom(true),
            Action::ZoomIn => self.step_zoom(ZOOM_STEP as i32),
            Action::ZoomOut => self.step_zoom(-(ZOOM_STEP as i32)),
            Action::ZoomReset => self.set_zoom(100),
            Action::RotateLeft => self.rotate_by(-90),
            Action::RotateRight => self.rotate_by(90),
            Action::ToggleWrapLines => self.toggle_wrap_lines(),
            Action::TextSizeSmaller => self.step_text_size(false),
            Action::TextSizeLarger => self.step_text_size(true),
            Action::TextSizeReset => self.reset_text_size(),
            Action::ToggleContinuous => self.toggle_view_mode(),
            Action::ToggleBookView => self.toggle_book_view(),
            Action::ScrollUp => self.scroll_by(0, -arrow),
            Action::ScrollDown => self.scroll_by(0, arrow),
            Action::PageDown => self.scroll_by(0, page_step),
            Action::PageUp => self.scroll_by(0, -page_step),
            Action::NextPage => self.jump_page(1),
            Action::PrevPage => self.jump_page(-1),
            Action::FirstPage => self.jump_edge(false),
            Action::LastPage => self.jump_edge(true),
        }
    }

    fn active_panel_tool(&self, kind: PanelKind) -> AnnotKind {
        match kind {
            PanelKind::Marker => self.marker_tool,
            PanelKind::Pen => AnnotKind::Ink,
        }
    }

    fn is_freehand_active(&self) -> bool {
        self.tabs.active_tab().is_some_and(|t| t.supports_annotations)
            && (self.pen_mode
                || (self.marker_mode
                    && self.marker_tool == AnnotKind::Highlight
                    && !self.tool_colors.mark_text_only()))
    }

    fn is_text_marker_active(&self) -> bool {
        !self.tabs.is_empty() && self.marker_mode && !self.is_freehand_active()
    }

    fn toggle_marker_mode(&mut self) {
        if self.tabs.is_empty() {
            self.marker_mode = false;
            return;
        }
        self.marker_mode = !self.marker_mode;
        if self.marker_mode {
            self.pen_mode = false;
            self.ink_drag = None;
            if self.is_freehand_active() {
                self.clear_selection();
                self.drag_state = None;
            }
        } else {
            self.ink_drag = None;
        }
        self.update_cursor_icon();
        self.request_redraw();
    }

    fn toggle_pen_mode(&mut self) {
        if self.tabs.is_empty() {
            self.pen_mode = false;
            return;
        }
        self.pen_mode = !self.pen_mode;
        if self.pen_mode {
            self.marker_mode = false;
            self.clear_selection();
            self.drag_state = None;
        } else {
            self.ink_drag = None;
        }
        self.update_cursor_icon();
        self.request_redraw();
    }

    fn toggle_edit_saved_marks(&mut self) {
        self.edit_saved_marks = !self.edit_saved_marks;
        if !self.edit_saved_marks {
            if self.note_editor.as_ref().is_some_and(|ed| {
                self.tabs.active_tab().and_then(|t| t.annots.get(ed.annot_id)).is_some_and(Annotation::is_saved)
            }) {
                self.close_note_editor();
            }
            if let Some(tab) = self.tabs.active_tab_mut() {
                if let Some(id) = tab.selected_annot {
                    if tab.annots.get(id).is_some_and(Annotation::is_saved) {
                        tab.selected_annot = None;
                    }
                }
            }
            if let Some(id) = self.recolor_target {
                if self.tabs.active_tab().and_then(|t| t.annots.get(id)).is_some_and(Annotation::is_saved) {
                    self.recolor_target = None;
                }
            }
        }
        self.request_redraw();
    }

    fn handle_escape(&mut self, event_loop: &ActiveEventLoop) {
        if self.thumb_grid.is_some() {
            self.thumb_grid = None;
            self.render_queue.cancel_thumbs();
            self.update_cursor_icon();
            self.request_redraw();
        } else if self.forms.active_field.is_some() {
            if self.forms.blur_text() {
                self.update_title();
                self.request_redraw();
            }
        } else if self.tabs.active_tab().is_some_and(|t| t.find.is_some()) {
            self.close_find_bar();
        } else if self.clear_selection() {
            self.request_redraw();
        } else if self.tabs.active_tab_mut().and_then(|t| t.selected_annot.take()).is_some() {
            self.request_redraw();
        } else if self.marker_mode || self.pen_mode {
            self.marker_mode = false;
            self.pen_mode = false;
            self.ink_drag = None;
            self.update_cursor_icon();
            self.request_redraw();
        } else if self.split_view.is_some() {
            self.split_view = None;
            self.request_redraw();
        } else if let Some(job) = &self.active_flow_open {
            job.cancel.store(true, Ordering::Release);
            self.active_flow_open = None;
            self.update_title();
            self.request_redraw();
        } else if let Some(job) = &self.active_extract {
            job.cancel.store(true, Ordering::Release);
        } else if let Some(job) = &self.active_print {
            job.cancel.store(true, Ordering::Release);
        } else if self.tabs.is_empty() {
            self.request_exit(event_loop);
        }
    }

    fn clear_selection(&mut self) -> bool {
        let cleared = self.tabs.active_tab_mut().and_then(|t| t.selection.take()).is_some();
        if cleared {
            self.retain_needed_page_texts();
        }
        cleared
    }

    fn highlight_selection_with_color(&mut self, color: Color) {
        let Some(sel) = self.tabs.active_tab().and_then(|t| t.selection) else { return };
        let (start, end) = sel.ordered();
        for p in start.page..=end.page {
            self.ensure_page_text(p);
        }
        let quads = annot::quads_from_selection(|p| self.page_texts.get(&p), sel);
        if quads.is_empty() {
            return;
        }
        let thickness = self.tool_colors.thickness_of(AnnotKind::Highlight);
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.annots.create_from_pages_with_thickness(AnnotKind::Highlight, color, thickness, quads);
            tab.selection = None;
            tab.selected_annot = None;
        }
        self.retain_needed_page_texts();
        self.update_title();
        self.request_redraw();
    }

    fn create_annotation(&mut self, kind: AnnotKind) {
        let Some(sel) = self.tabs.active_tab().and_then(|t| t.selection) else { return };
        let (start, end) = sel.ordered();
        for p in start.page..=end.page {
            self.ensure_page_text(p);
        }
        let quads = annot::quads_from_selection(|p| self.page_texts.get(&p), sel);
        if quads.is_empty() {
            return;
        }
        let color = self.tool_colors.take_for_tool(kind);
        let thickness = self.tool_colors.thickness_of(kind);
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.annots.create_from_pages_with_thickness(kind, color, thickness, quads);
            tab.selection = None;
            tab.selected_annot = None;
        }
        self.retain_needed_page_texts();
        self.update_title();
        self.request_redraw();
    }

    fn delete_selected_annotation(&mut self) {
        let allow_saved = self.edit_saved_marks;
        let deleted = self.tabs.active_tab_mut().is_some_and(|tab| {
            let Some(id) = tab.selected_annot else { return false };
            if tab.annots.delete_editable(id, allow_saved) {
                tab.selected_annot = None;
                true
            } else {
                false
            }
        });
        if deleted {
            self.update_title();
            self.request_redraw();
        }
    }

    fn undo_annotation(&mut self) {
        let allow_saved = self.edit_saved_marks;
        let changed = self.tabs.active_tab_mut().is_some_and(|tab| {
            if tab.annots.undo_editable(allow_saved).is_some() {
                tab.selected_annot = None;
                true
            } else {
                false
            }
        });
        if changed {
            self.update_title();
            self.request_redraw();
        }
    }

    fn redo_annotation(&mut self) {
        let allow_saved = self.edit_saved_marks;
        let changed = self.tabs.active_tab_mut().is_some_and(|tab| {
            if tab.annots.redo_editable(allow_saved).is_some() {
                tab.selected_annot = None;
                true
            } else {
                false
            }
        });
        if changed {
            self.update_title();
            self.request_redraw();
        }
    }

    fn selected_text_cached(&self) -> Option<String> {
        let sel = self.tabs.active_tab().and_then(|t| t.selection)?;
        let (start, end) = sel.ordered();
        let refs: Vec<(usize, &PageText)> = self
            .page_texts
            .range(start.page..=end.page)
            .map(|(&p, pt)| (p, pt))
            .collect();
        let text = selection::build_selected_text(&refs, sel);
        (!text.is_empty()).then_some(text)
    }

    fn annot_has_text_quads(&self, annot_id: u64) -> bool {
        self.tabs
            .active_tab()
            .and_then(|t| t.annots.get(annot_id))
            .is_some_and(|a| {
                matches!(
                    a.kind,
                    AnnotKind::Highlight | AnnotKind::Underline | AnnotKind::StrikeOut | AnnotKind::Squiggly
                ) && !a.quads.is_empty()
            })
    }

    fn annot_quads_text(&mut self, annot_id: u64) -> Option<String> {
        let (page, quads) = {
            let tab = self.tabs.active_tab()?;
            let a = tab.annots.get(annot_id)?;
            if !matches!(
                a.kind,
                AnnotKind::Highlight | AnnotKind::Underline | AnnotKind::StrikeOut | AnnotKind::Squiggly
            ) || a.quads.is_empty()
            {
                return None;
            }
            (a.page, a.quads.clone())
        };
        self.ensure_page_text(page);
        let pt = self.page_texts.get(&page)?;
        let mut out = String::new();
        for cb in &pt.chars {
            let b = cb.box_pts;
            let cx = b.x + b.width * 0.5;
            let cy = b.y + b.height * 0.5;
            if quads.iter().any(|q| cx >= q.x && cx <= q.x + q.width && cy >= q.y && cy <= q.y + q.height) {
                out.push(cb.ch);
            }
        }
        let trimmed = out.trim();
        if trimmed.is_empty() { None } else { Some(trimmed.to_string()) }
    }

    fn selected_text_string(&mut self) -> Option<String> {
        if let Some(sel) = self.tabs.active_tab().and_then(|t| t.selection) {
            let (start, end) = sel.ordered();
            for p in start.page..=end.page {
                self.ensure_page_text(p);
            }
            return self.selected_text_cached();
        }
        self.recolor_target.and_then(|id| self.annot_quads_text(id))
    }

    fn copy_selection(&mut self) {
        if let Some(text) = self.selected_text_string() {
            textinput::clipboard_set_text(&text);
        }
        self.retain_needed_page_texts();
    }

    fn cycle_reading_mode(&mut self) {
        self.set_reading_mode(self.prefs.reading_mode.next());
    }

    fn set_reading_mode(&mut self, mode: lastpos::ReadingMode) {
        if self.prefs.reading_mode != mode {
            self.prefs.reading_mode = mode;
            let _ = lastpos::save_prefs(&self.prefs);
            self.request_redraw();
        }
    }

    fn export_annotations_summary(&mut self) {
        let Some(tab) = self.tabs.active_tab() else { return };
        let default_name = tab
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| format!("{s} - annotations.md"))
            .unwrap_or_else(|| "annotations.md".to_string());
        let Some(w) = self.window.as_ref() else { return };
        let Some(out_path) = menu::save_pdf_dialog(w, &tab.path.with_file_name(&default_name)) else {
            return;
        };
        let mut md = format!("# Annotations: {}\n\n", tab.title);
        for a in tab.annots.items() {
            if a.state == AnnotState::Deleted {
                continue;
            }
            let label = match a.kind {
                AnnotKind::Highlight => "Highlight",
                AnnotKind::Underline => "Underline",
                AnnotKind::StrikeOut => "StrikeOut",
                AnnotKind::Squiggly => "Squiggly",
                AnnotKind::Ink => "Ink",
                AnnotKind::Note => "Note",
                AnnotKind::TextBox => "TextBox",
            };
            let _ = std::fmt::Write::write_fmt(&mut md, format_args!("- **Page {} ({label})**", a.page + 1));
            if !a.note_text.trim().is_empty() {
                let _ = std::fmt::Write::write_fmt(&mut md, format_args!(": {}", a.note_text.trim()));
            }
            md.push('\n');
        }
        if let Err(err) = std::fs::write(&out_path, md.as_bytes()) {
            self.last_error = Some(format!("Export failed: {err}"));
            self.update_title();
            self.request_redraw();
        }
    }

    fn search_in_browser(&mut self) {
        let Some(text) = self.selected_text_string() else { return };
        match search_web::build_search_url(self.prefs.search_engine, &self.prefs.custom_search_url, &text) {
            Ok(url) => {
                if let Err(err) = menu::open_external_url(self.window.as_deref(), &url) {
                    self.last_error = Some(err);
                    self.update_title();
                    self.request_redraw();
                }
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
                self.update_title();
                self.request_redraw();
            }
        }
    }

    fn open_settings_panel(&mut self) {
        self.popup_menu.close();
        self.tool_panel.close();
        self.shortcuts_panel = None;
        self.extract_panel = None;
        self.close_note_editor();
        self.clear_bar_hovers();
        self.tooltip = None;
        self.settings_panel = Some(SettingsPanel::new(&self.prefs));
        self.request_redraw();
    }

    fn open_find_bar(&mut self) {
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        self.page_box.cancel();
        let find = tab.find.get_or_insert_with(TabFindState::default);
        find.input.focus_select_all();
        self.clamp_scroll_and_page();
        self.request_redraw();
    }

    fn toggle_find_bar(&mut self) {
        if self.tabs.active_tab().is_some_and(|t| t.find.is_some()) {
            self.close_find_bar();
        } else {
            self.open_find_bar();
        }
    }

    fn close_find_bar(&mut self) {
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        if let Some(mut find) = tab.find.take() {
            find.cancel_search();
            drop(find);
            self.clamp_scroll_and_page();
            self.request_redraw();
        }
    }

    fn start_find_search(&mut self) {
        let Some(tab) = self.tabs.active_tab_mut() else { return };
        let Some(find) = tab.find.as_mut() else { return };
        if find.input.text.trim().is_empty() {
            find.clear_results();
            self.request_redraw();
            return;
        }
        let query = find.input.text.clone();
        let case_sensitive = find.case_sensitive;
        let start_page = tab.page;
        let tab_id = tab.id;
        let page_count = tab.page_sizes.len();
        let Some(doc_factory) = tab.document.as_deref().and_then(|d| d.clone_search_doc()) else {
            find.finish_search(false);
            self.request_redraw();
            return;
        };
        let (search_id, cancel) = find.begin_search();
        let proxy = self.proxy.clone();
        let _ = std::thread::Builder::new().name("pdf-search".into()).spawn(move || {
            run_search_worker(doc_factory, query, case_sensitive, start_page, page_count, tab_id, search_id, cancel, proxy);
        });
        self.request_redraw();
    }

    fn step_find(&mut self, forward: bool) {
        let target = {
            let Some(tab) = self.tabs.active_tab_mut() else { return };
            let Some(find) = tab.find.as_mut() else { return };
            let next_idx = if forward { find.step_next() } else { find.step_prev() };
            next_idx.and_then(|i| find.matches.get(i)).and_then(|m| m.boxes.first().map(|&b| (m.page, b)))
        };
        if let Some((page, box_pts)) = target {
            self.jump_to_match(page, box_pts);
        } else {
            self.request_redraw();
        }
    }

    fn jump_to_match(&mut self, page: usize, box_pts: TextBox) {
        let Some(window) = &self.window else { return };
        let (win_w, pdf_h) = self.viewport_size(window);
        let scale = {
            let Some(tab) = self.tabs.active_tab() else { return };
            render_scale(tab.zoom_percent, window)
        };
        let needs_single_rebuild = self.tabs.active_tab().is_some_and(|t| {
            !t.continuous && !self.layout.as_ref().is_some_and(|l| l.pages.iter().any(|p| p.page_index == page))
        });
        if needs_single_rebuild {
            if let Some(tab) = self.tabs.active_tab_mut() {
                tab.page = page;
                tab.scroll_x = 0;
                tab.scroll_y = 0;
            }
            self.cached_regions.clear();
            self.rebuild_layout();
        }

        let (Some(layout), Some(tab)) = (&self.layout, self.tabs.active_tab_mut()) else { return };
        let Some(&(bw, bh)) = tab.page_sizes.get(page) else { return };
        let Some(pbox) = layout.pages.iter().find(|p| p.page_index == page) else { return };
        let (rel_x, rel_y, mw, mh) = find::rotated_match_rect(bw, bh, box_pts, tab.rotation, scale);
        let doc_y = pbox.top + rel_y as i64;
        let doc_win_y = layout::doc_window_y(pdf_h, layout.total_height, tab.scroll_y);
        let sy0 = doc_win_y + doc_y;
        let sy1 = sy0 + mh as i64;
        if sy0 < 0 || sy1 > pdf_h as i64 {
            tab.scroll_y = (doc_y + mh as i64 / 2 - pdf_h as i64 / 2).clamp(0, layout.max_scroll_y(pdf_h));
        }

        if layout.max_width > win_w as i64 {
            let page_win_x = layout::doc_item_window_x(win_w, layout.max_width, pbox.left, tab.scroll_x);
            let sx0 = page_win_x + rel_x as i64;
            let sx1 = sx0 + mw as i64;
            if sx0 < 0 || sx1 > win_w as i64 {
                tab.scroll_x = (pbox.left + rel_x as i64 + mw as i64 / 2 - win_w as i64 / 2).clamp(0, layout.max_scroll_x(win_w));
            }
        }
        tab.page = layout.row_containing_page(page).map_or(page, |r| r.anchor_page());
        self.update_title();
        self.request_redraw();
    }

    fn start_print(&mut self) {
        if self.active_print.is_some() {
            return;
        }
        let Some(window) = self.window.as_ref().cloned() else { return };
        let Some(total_pages) = self.tabs.active_tab().map(|t| t.page_sizes.len()).filter(|&n| n > 0) else {
            return;
        };
        let dialog_job = match print::show_print_dialog(&window, total_pages) {
            Ok(Some(job)) => job,
            Ok(None) => return,
            Err(err) => {
                self.show_error_modal(&err);
                return;
            }
        };
        let Some(snapshot) = self.build_print_snapshot() else {
            self.show_error_modal("Could not prepare document for printing.");
            return;
        };
        let job_id = snapshot.job_id;
        let cancel = Arc::new(AtomicBool::new(false));
        let total = print::expand_pages(
            &dialog_job.selection,
            snapshot.current_page,
            snapshot.page_sizes.len(),
            dialog_job.copies,
            dialog_job.collate,
        )
        .len();
        self.active_print = Some(ActivePrintJob {
            job_id,
            cancel: Arc::clone(&cancel),
            page: usize::from(total > 0),
            total,
        });
        self.update_title();
        print::spawn_print_job(snapshot, dialog_job, cancel, self.proxy.clone());
    }

    fn build_print_snapshot(&mut self) -> Option<PrintSnapshot> {
        let tab = self.tabs.active_tab()?;
        let doc_factory = tab.document.as_deref()?.clone_search_doc()?;
        let mut annots_by_page: BTreeMap<usize, Vec<Annotation>> = BTreeMap::new();
        let mut skip_by_page: BTreeMap<usize, Vec<(u32, i32)>> = BTreeMap::new();
        for a in tab.annots.items() {
            if a.state != AnnotState::Deleted {
                annots_by_page.entry(a.page).or_default().push(a.clone());
            }
            if a.state != AnnotState::New {
                if let Some((num, g)) = a.pdf_ref {
                    skip_by_page.entry(a.page).or_default().push((num, g as i32));
                }
            }
        }
        let job_id = self.next_print_id;
        self.next_print_id += 1;
        Some(PrintSnapshot {
            job_id,
            doc_title: tab.title.clone(),
            doc_factory,
            current_page: tab.page,
            view_rotation: tab.rotation,
            page_sizes: tab.page_sizes.clone(),
            annots_by_page,
            skip_by_page,
        })
    }

    fn handle_print_event(&mut self, event: PrintEvent) {
        match event {
            PrintEvent::Progress { job_id, page, total } => {
                if let Some(job) = &mut self.active_print {
                    if job.job_id == job_id {
                        job.page = page;
                        job.total = total;
                        self.update_title();
                    }
                }
            }
            PrintEvent::Finished { job_id, error } => {
                if self.active_print.as_ref().is_some_and(|j| j.job_id == job_id) {
                    self.active_print = None;
                    self.update_title();
                }
                if let (Some(err), Some(window)) = (error, self.window.as_ref()) {
                    self.show_error_modal(&err);
                }
            }
        }
    }

    fn begin_extract_job(&mut self, pages: Vec<usize>, range_text: &str, include_marks: bool, open_after: bool) {
        if self.active_extract.is_some() {
            return;
        }
        let Some(window) = self.window.as_ref().cloned() else { return };
        let Some((src_path, data)) = self.tabs.active_tab().and_then(|t| {
            let d = t.document.as_deref()?.pdf_data()?;
            Some((t.path.clone(), d))
        }) else {
            self.show_error_modal("Could not prepare document for extraction.");
            return;
        };
        if let Err(err) = pdf_extract::check_not_encrypted(data.as_ref()) {
            self.show_error_modal(&err);
            return;
        }
        let suggested = pdf_extract::default_extract_path(&src_path, range_text);
        let Some(dest_path) = menu::save_pdf_dialog(&window, &suggested) else { return };
        if let Some(msg) = check_readonly_target(&dest_path) {
            self.show_error_modal(&msg);
            return;
        }
        let Some(mut tmp_guard) = create_temp_guard(&dest_path) else {
            self.show_error_modal("Could not prepare temporary file path.");
            return;
        };
        let tmp_path = tmp_guard.0.clone();
        tmp_guard.disarm();

        let job_id = self.next_print_id;
        self.next_print_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_extract = Some(ActiveExtractJob {
            job_id,
            cancel: Arc::clone(&cancel),
            page: usize::from(!pages.is_empty()),
            total: pages.len(),
        });
        self.update_title();
        pdf_extract::spawn_extract_job(
            job_id,
            data,
            pages,
            include_marks,
            open_after,
            tmp_path,
            dest_path,
            cancel,
            self.proxy.clone(),
        );
    }

    fn handle_extract_event(&mut self, event: ExtractEvent) {
        match event {
            ExtractEvent::Progress { job_id, page, total } => {
                if let Some(job) = &mut self.active_extract {
                    if job.job_id == job_id {
                        job.page = page;
                        job.total = total;
                        self.update_title();
                    }
                }
            }
            ExtractEvent::Finished { job_id, tmp_path, dest_path, open_after, cancelled, error } => {
                if self.active_extract.as_ref().is_some_and(|j| j.job_id == job_id) {
                    self.active_extract = None;
                    self.update_title();
                }
                if cancelled {
                    let _ = fs::remove_file(&tmp_path);
                    return;
                }
                if let Some(err) = error {
                    let _ = fs::remove_file(&tmp_path);
                    if let Some(window) = &self.window {
                        self.show_error_modal(&err);
                    }
                    return;
                }
                let mut guard = TempFileGuard(tmp_path, true);
                let replacing_active = self
                    .tabs
                    .active_tab()
                    .is_some_and(|t| bookmarks::paths_equal(&t.path, &dest_path));
                if replacing_active {
                    self.cached_regions.clear();
                    self.page_texts.clear();
                    self.layout = None;
                    if let Some(t) = self.tabs.active_tab_mut() {
                        if let Some(mut find) = t.find.take() {
                            find.cancel_search();
                        }
                        t.document = None;
                    }
                }
                if let Err(err) = menu::replace_file_atomic(&guard.0, &dest_path) {
                    if replacing_active {
                        if let Ok(doc) = open_hayro_doc(&dest_path) {
                            if let Some(t) = self.tabs.active_tab_mut() {
                                t.document = Some(doc);
                            }
                            self.rebuild_layout();
                            self.request_redraw();
                        }
                    }
                    if let Some(window) = &self.window {
                        self.show_error_modal(&err);
                    }
                    return;
                }
                guard.disarm();
                if replacing_active {
                    if let Ok(doc) = open_hayro_doc(&dest_path) {
                        self.apply_reloaded_saved_doc(&dest_path, doc, None);
                    }
                    return;
                }
                if open_after {
                    self.start_open_path(&dest_path);
                }
            }
        }
    }

    fn handle_search_event(&mut self, event: SearchEvent) {
        let jumped = match event {
            SearchEvent::PageBatch { tab_id, search_id, page, matches } => {
                let Some(tab) = self.tabs.active_tab_mut() else { return };
                if tab.id != tab_id {
                    return;
                }
                let Some(find) = tab.find.as_mut() else { return };
                if find.search_id != search_id {
                    return;
                }
                let first_arrived = find.push_page_matches(page, matches);
                if first_arrived {
                    find.current_match().and_then(|m| m.boxes.first().map(|&b| (m.page, b)))
                } else {
                    None
                }
            }
            SearchEvent::Finished { tab_id, search_id, any_text } => {
                let Some(tab) = self.tabs.active_tab_mut() else { return };
                if tab.id != tab_id {
                    return;
                }
                let Some(find) = tab.find.as_mut() else { return };
                if find.search_id != search_id {
                    return;
                }
                find.finish_search(any_text);
                None
            }
        };
        if let Some((page, box_pts)) = jumped {
            self.jump_to_match(page, box_pts);
        } else {
            self.request_redraw();
        }
    }

    fn blur_find_input(&mut self) -> bool {
        if let Some(find) = self.tabs.active_tab_mut().and_then(|t| t.find.as_mut()) {
            if find.input.focused {
                find.input.blur();
                return true;
            }
        }
        false
    }

    fn switch_relative_tab(&mut self, prev: bool) {
        self.cached_regions.clear();
        self.layout = None;
        let res = if prev { self.tabs.prev_tab() } else { self.tabs.next_tab() };
        self.finish_tab_action(res);
    }

    fn focus_page_box(&mut self) {
        if let Some(tab) = self.tabs.active_tab_mut() {
            if let Some(find) = tab.find.as_mut() {
                find.input.blur();
            }
            self.show_toolbar = true;
            self.page_box.focus(tab.page + 1);
            self.request_redraw();
        }
    }

    fn step_zoom(&mut self, delta: i32) {
        if let Some(zoom) = self.tabs.active_tab().map(|t| t.zoom_percent) {
            let next = (zoom as i32 + delta).max(0) as u32;
            self.set_zoom(next);
        }
    }

    fn handle_page_box_key(&mut self, event: &KeyEvent, ctrl: bool) {
        let mut changed = false;
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.page_box.cancel();
                changed = true;
            }
            Key::Named(NamedKey::Enter) => {
                let total = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
                if let Some(target) = self.page_box.submit(total) {
                    self.jump_to_page(target);
                }
                changed = true;
            }
            Key::Named(NamedKey::Backspace) => changed = self.page_box.backspace(),
            Key::Character(s) if !ctrl && s.chars().count() == 1 => {
                if let Some(ch) = s.chars().next() {
                    changed = self.page_box.push_digit(ch);
                }
            }
            _ => {}
        }
        if changed {
            if let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }

    fn arrow_step(&self) -> i32 {
        let factor = self.window.as_ref().map(|w| effective_scale(w) as f32).unwrap_or(1.0);
        (ARROW_SCROLL_PX * factor).round() as i32
    }

    fn handle_wheel(&mut self, delta: MouseScrollDelta) {
        let source = settings_panel::classify_wheel_source(delta);
        let (lx, ly) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (x, y),
            MouseScrollDelta::PixelDelta(pos) => {
                (pos.x as f32 / ARROW_SCROLL_PX, pos.y as f32 / ARROW_SCROLL_PX)
            }
        };
        if lx == 0.0 && ly == 0.0 {
            return;
        }
        if let Some(sp) = &mut self.settings_panel {
            if let Some(w) = &self.window {
                let size = w.inner_size();
                if ly != 0.0 && sp.on_wheel(ly as f64, size.width, size.height, effective_scale(w), &self.prefs) {
                    self.request_redraw();
                }
            }
            return;
        }
        if let Some(panel) = &mut self.shortcuts_panel {
            if let Some(w) = &self.window {
                let size = w.inner_size();
                if ly != 0.0 && panel.on_wheel(ly as f64, size.width, size.height, effective_scale(w), &self.key_bindings) {
                    self.request_redraw();
                }
            }
            return;
        }
        if self.extract_panel.is_some() {
            return;
        }
        if let Some(mut ed) = self.note_editor.take() {
            if let Some(w) = self.window.as_ref().cloned() {
                let size = w.inner_size();
                let ui_scale = effective_scale(&w);
                let (tab_h, tool_h, find_h) = self.top_bars(&w, size.height);
                let top_off = tab_h + tool_h + find_h;
                let anchor = self.note_anchor_rect(ed.annot_id).unwrap_or(RectPx { x: 40, y: top_off + 20, w: 22, h: 22 });
                if ed.contains(self.cursor_pos.0, self.cursor_pos.1, anchor, top_off, size.width, size.height, ui_scale) {
                    if ly != 0.0 && ed.on_wheel(ly as f64, self.cursor_pos.0, self.cursor_pos.1, anchor, top_off, size.width, size.height, ui_scale, self.text.as_mut()) {
                        self.request_redraw();
                    }
                    self.note_editor = Some(ed);
                    return;
                }
                self.note_editor = Some(ed);
                self.close_note_editor();
                self.request_redraw();
            } else {
                self.note_editor = Some(ed);
            }
        }
        if let Some(sl) = self.window.as_ref().and_then(|w| self.sidebar_layout(w)) {
            if sl.rect.contains(self.cursor_pos.0, self.cursor_pos.1) {
                let active_path = self.tabs.active_tab().map(|t| t.path.clone());
                let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
                if ly != 0.0 && self.sidebar.wheel_scroll(ly as f64, &sl, active_path.as_deref(), bms) {
                    self.update_tooltip_at(self.cursor_pos.0, self.cursor_pos.1);
                    self.request_redraw();
                }
                return;
            }
        }
        if self.tabs.is_empty() {
            return;
        }
        if self.thumb_grid.is_some() {
            let geom = self.window.as_ref().zip(self.tabs.active_tab()).map(|(w, tab)| {
                let size = w.inner_size();
                let scale = effective_scale(w);
                let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
                let pdf_h = size.height.saturating_sub(tab_h + tool_h + find_h);
                let doc_x = self.doc_origin_x(w);
                let doc_w = size.width.saturating_sub(doc_x);
                let arrow = self.arrow_step() as f32;
                (doc_w, pdf_h, scale, tab.page_sizes.len(), arrow)
            });
            if let (Some(grid), Some((doc_w, pdf_h, scale, count, arrow))) = (&mut self.thumb_grid, geom) {
                let m = thumb_grid::GridMetrics::compute(doc_w, count, scale);
                let mult = match source {
                    WheelSource::MouseWheel => self.prefs.scroll_wheel_speed,
                    WheelSource::Touchpad => self.prefs.scroll_touchpad_speed,
                };
                let dy = -(ly * arrow * mult).round() as i64;
                let next = (grid.scroll_y + dy).clamp(0, m.max_scroll_y(pdf_h));
                if next != grid.scroll_y {
                    grid.scroll_y = next;
                    self.request_redraw();
                }
            }
            return;
        }
        if self.modifiers.control_key() && ly != 0.0 {
            self.handle_ctrl_wheel_zoom(ly, source);
            return;
        }
        let mult = match source {
            WheelSource::MouseWheel => self.prefs.scroll_wheel_speed,
            WheelSource::Touchpad => self.prefs.scroll_touchpad_speed,
        };
        let step = self.arrow_step() as f32 * mult;
        let dx = if self.modifiers.shift_key() && lx == 0.0 { -(ly * step).round() as i32 } else { -(lx * step).round() as i32 };
        let dy = if self.modifiers.shift_key() && lx == 0.0 { 0 } else { -(ly * step).round() as i32 };
        if let Some(sv_info) = self.split_view.as_ref().zip(self.window.as_ref()).zip(self.tabs.active_tab()).and_then(|((sv, w), tab)| {
            let size = w.inner_size();
            let scale = effective_scale(w);
            let doc_x = self.doc_origin_x(w);
            let doc_w = size.width.saturating_sub(doc_x);
            if !sv.is_over_right(self.cursor_pos.0, doc_x, doc_w, scale) {
                return None;
            }
            let g = split_view::compute_geometry(doc_x, doc_w, scale);
            let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
            let pdf_h = size.height.saturating_sub(tab_h + tool_h + find_h);
            let r_scale = render_scale_for(tab.zoom_percent, scale);
            let (pw_pt, ph_pt) = sv.right_page_size_pt(&tab.page_sizes);
            let (pw_pt, ph_pt) = document::rotated_size(pw_pt, ph_pt, tab.rotation);
            let pw = ((pw_pt * r_scale).round() as u32).max(1);
            let ph = ((ph_pt * r_scale).round() as u32).max(1);
            let content_h = pdf_h.saturating_sub(split_view::right_header_h(scale));
            Some((pw, ph, g.right_w, content_h, sv.right_page_count(tab.page_sizes.len())))
        }) {
            if let Some(sv) = &mut self.split_view {
                let before = (sv.right_scroll_x, sv.right_scroll_y);
                sv.scroll_right(dx, dy, sv_info.0, sv_info.1, sv_info.2, sv_info.3, sv_info.4);
                if (sv.right_scroll_x, sv.right_scroll_y) != before {
                    self.request_redraw();
                }
                return;
            }
        }
        self.scroll_by(dx, dy);
    }

    fn handle_ctrl_wheel_zoom(&mut self, ly: f32, source: WheelSource) {
        if self.zoom_wheel_accum * ly < 0.0 {
            self.zoom_wheel_accum = 0.0;
        }
        let scaled_ly = match source {
            WheelSource::MouseWheel => ly,
            WheelSource::Touchpad => ly * self.prefs.zoom_pinch_speed,
        };
        self.zoom_wheel_accum += scaled_ly;
        let factor = match source {
            WheelSource::MouseWheel => settings_panel::zoom_step_factor(self.prefs.zoom_wheel_speed),
            WheelSource::Touchpad => 1.10,
        };
        while self.zoom_wheel_accum.abs() >= 1.0 {
            let dir = if self.zoom_wheel_accum > 0.0 { 1 } else { -1 };
            self.zoom_wheel_accum -= dir as f32;
            let (Some(window), Some(tab)) = (&self.window, self.tabs.active_tab()) else { break };
            let size = window.inner_size();
            let (tab_h, tool_h, find_h) = self.top_bars(window, size.height);
            let top_off = tab_h + tool_h + find_h;
            let doc_x = self.doc_origin_x(window);
            let doc_w = size.width.saturating_sub(doc_x);
            let pdf_h = size.height.saturating_sub(top_off);
            let ax = (self.cursor_pos.0 - doc_x as f64).clamp(0.0, doc_w as f64);
            let ay = (self.cursor_pos.1 - top_off as f64).clamp(0.0, pdf_h as f64);
            let next = if dir > 0 {
                ((tab.zoom_percent as f32) * factor).round().max(tab.zoom_percent as f32 + 1.0) as u32
            } else {
                ((tab.zoom_percent as f32) / factor).round().min(tab.zoom_percent as f32 - 1.0).max(1.0) as u32
            };
            self.set_zoom_at(next, ax, ay);
        }
    }

    fn handle_pinch_gesture(&mut self, delta: f64) {
        if self.tabs.is_empty() || delta == 0.0 {
            return;
        }
        self.pinch_accum += delta * self.prefs.zoom_pinch_speed as f64;
        while self.pinch_accum.abs() >= 0.08 {
            let dir = if self.pinch_accum > 0.0 { 1.0 } else { -1.0 };
            self.pinch_accum -= dir * 0.08;
            let (Some(window), Some(tab)) = (&self.window, self.tabs.active_tab()) else { break };
            let size = window.inner_size();
            let (tab_h, tool_h, find_h) = self.top_bars(window, size.height);
            let top_off = tab_h + tool_h + find_h;
            let doc_x = self.doc_origin_x(window);
            let doc_w = size.width.saturating_sub(doc_x);
            let pdf_h = size.height.saturating_sub(top_off);
            let ax = (self.cursor_pos.0 - doc_x as f64).clamp(0.0, doc_w as f64);
            let ay = (self.cursor_pos.1 - top_off as f64).clamp(0.0, pdf_h as f64);
            let next = if dir > 0.0 {
                ((tab.zoom_percent as f64) * 1.10).round().max(tab.zoom_percent as f64 + 1.0) as u32
            } else {
                ((tab.zoom_percent as f64) / 1.10).round().min(tab.zoom_percent as f64 - 1.0).max(1.0) as u32
            };
            self.set_zoom_at(next, ax, ay);
        }
    }

    fn handle_mouse_click(&mut self, event_loop: &ActiveEventLoop, state: ElementState, button: MouseButton) {
        if state == ElementState::Released {
            let was_eating = self.eat_release;
            self.eat_release = false;
            self.tool_panel.on_mouse_up();
            if button == MouseButton::Left {
                if self.sidebar.resizing {
                    self.sidebar.resizing = false;
                    self.update_cursor_icon();
                    return;
                }
                if let Some(ed) = &mut self.note_editor {
                    ed.on_mouse_up();
                }
                if let Some(drag) = self.note_drag.take() {
                    match annot::decide_note_release(drag.moved, drag.decision) {
                        annot::NoteReleaseOutcome::CommitMove => {
                            if let Some(tab) = self.tabs.active_tab_mut() {
                                if drag.resize_corner.is_some() {
                                    tab.annots.commit_textbox_resize(drag.id, drag.orig_pos, drag.orig_box, self.edit_saved_marks);
                                } else {
                                    tab.annots.commit_note_move(drag.id, drag.orig_pos, self.edit_saved_marks);
                                }
                            }
                            self.update_title();
                            self.request_redraw();
                        }
                        annot::NoteReleaseOutcome::OpenEditor => {
                            if !was_eating {
                                self.open_note_editor_for(drag.id);
                            }
                        }
                        annot::NoteReleaseOutcome::KeepClosed => {
                            self.request_redraw();
                        }
                    }
                } else if let Some(drag) = self.ink_drag.take() {
                    self.finish_ink_drag(drag);
                } else if let Some(drag) = self.drag_state.take() {
                    if !drag.active {
                        self.handle_doc_plain_click();
                    } else if self.is_text_marker_active() {
                        self.create_annotation(self.marker_tool);
                    }
                } else if !was_eating && self.is_text_marker_active() && self.tabs.active_tab().is_some_and(|t| t.selection.is_some()) {
                    self.create_annotation(self.marker_tool);
                }
            }
            return;
        }
        let Some(window) = &self.window else { return };
        let size = window.inner_size();
        let scale = effective_scale(window);
        let (cx, cy) = self.cursor_pos;
        let (tab_h, tool_h, find_h) = self.top_bars(window, size.height);
        let top_off = tab_h + tool_h + find_h;
        if self.tooltip.take().is_some() {
            self.request_redraw();
        }
        if let Some(mut sp) = self.settings_panel.take() {
            let ev = sp.on_mouse_down(button, cx, cy, size.width, size.height, scale, &mut self.prefs, self.text.as_mut());
            self.eat_release = button == MouseButton::Left;
            match ev {
                SettingsEvent::Closed | SettingsEvent::Outside => {
                    let _ = lastpos::save_prefs(&self.prefs);
                    self.request_redraw();
                }
                SettingsEvent::Changed => {
                    let _ = lastpos::save_prefs(&self.prefs);
                    self.settings_panel = Some(sp);
                    self.request_redraw();
                }
                SettingsEvent::Redraw => {
                    self.settings_panel = Some(sp);
                    self.request_redraw();
                }
                SettingsEvent::Handled => {
                    self.settings_panel = Some(sp);
                }
            }
            return;
        }
        if let Some(mut panel) = self.shortcuts_panel.take() {
            let ev = panel.on_mouse_down(
                button,
                self.modifiers.control_key(),
                self.modifiers.shift_key(),
                self.modifiers.alt_key(),
                cx,
                cy,
                size.width,
                size.height,
                scale,
                &mut self.key_bindings,
                self.text.as_mut(),
            );
            self.eat_release = button == MouseButton::Left;
            match ev {
                PanelEvent::Closed | PanelEvent::Outside => self.request_redraw(),
                PanelEvent::Changed => {
                    self.shortcuts_panel = Some(panel);
                    self.save_key_bindings();
                    self.request_redraw();
                }
                PanelEvent::Redraw => {
                    self.shortcuts_panel = Some(panel);
                    self.request_redraw();
                }
                PanelEvent::Handled => self.shortcuts_panel = Some(panel),
            }
            return;
        }
        if let Some(mut panel) = self.extract_panel.take() {
            let ev = panel.on_mouse_down(button, cx, cy, size.width, size.height, scale, self.text.as_mut());
            self.eat_release = button == MouseButton::Left;
            match ev {
                ExtractPanelEvent::Closed | ExtractPanelEvent::Outside => self.request_redraw(),
                ExtractPanelEvent::Redraw => {
                    self.extract_panel = Some(panel);
                    self.request_redraw();
                }
                ExtractPanelEvent::Submit { pages, range_text, include_marks, open_after } => {
                    self.request_redraw();
                    self.begin_extract_job(pages, &range_text, include_marks, open_after);
                }
                ExtractPanelEvent::Handled => self.extract_panel = Some(panel),
            }
            return;
        }

        if button == MouseButton::Left {
            if let Some(w) = self.window.clone() {
                if !w.is_maximized() {
                    if let Some(dir) = resize_direction_at(cx, cy, size.width, size.height, scale) {
                        let _ = w.drag_resize_window(dir);
                        return;
                    }
                }
            }
        }

        if self.error_modal.is_some() {
            if button == MouseButton::Left {
                let (_, ok_r) = error_modal_geom(size.width, size.height, scale);
                if ok_r.contains(cx, cy) {
                    self.error_modal = None;
                    self.error_modal_hover = false;
                    self.request_redraw();
                }
            }
            return;
        }
        if self.default_reader_modal_open {
            if button == MouseButton::Left {
                let (_, yes_r, no_r) = default_reader_modal_geom(size.width, size.height, scale);
                if yes_r.contains(cx, cy) {
                    self.default_reader_modal_open = false;
                    self.default_reader_hover = None;
                    self.prefs.asked_default_reader = true;
                    let _ = lastpos::save_prefs(&self.prefs);
                    menu::open_default_apps_settings(self.window.as_deref());
                    self.request_redraw();
                } else if no_r.contains(cx, cy) {
                    self.default_reader_modal_open = false;
                    self.default_reader_hover = None;
                    self.prefs.asked_default_reader = true;
                    let _ = lastpos::save_prefs(&self.prefs);
                    self.request_redraw();
                }
            }
            return;
        }

        if self.handle_tool_panel_press(button, cx, cy, tab_h, size.width, size.height, scale) {
            return;
        }

        if self.popup_menu.is_open() {
            self.drag_state = None;
            self.handle_open_menu_click(event_loop, button, cx, cy, tab_h, size.width, size.height, scale, tool_h + find_h);
            return;
        }

        let mut just_closed_note_id = None;
        if self.note_editor.is_some() {
            let (handled, closed_id) = self.handle_note_editor_press(button, cx, cy, top_off, size.width, size.height, scale);
            if handled {
                return;
            }
            just_closed_note_id = closed_id;
        }

        if button == MouseButton::Right {
            if cy >= top_off as f64 {
                self.page_box.cancel();
                self.blur_find_input();
                if self.handle_sidebar_right_press(cx, cy) {
                    return;
                }
                self.open_context_menu_at(cx, cy);
                self.eat_release = true;
            }
            return;
        }

        let hit = tabbar::hit_test(cx, cy, size.width, scale, self.tabs.len());
        match (button, hit) {
            (MouseButton::Left, TabHit::Menu) => {
                self.page_box.cancel();
                let r = tabbar::menu_btn_rect(scale);
                self.open_menu_at(MenuAnchor::Hamburger, r.x as i32, (r.y + r.h) as i32);
                self.eat_release = true;
                return;
            }
            (MouseButton::Left, TabHit::Tab(i)) => { self.switch_tab(i); return; }
            (MouseButton::Left, TabHit::Close(i)) => { self.close_tab(i); return; }
            (MouseButton::Middle, TabHit::Tab(i) | TabHit::Close(i)) => { self.close_tab(i); return; }
            (MouseButton::Left, TabHit::Minimize) => {
                if let Some(w) = &self.window {
                    w.set_minimized(true);
                }
                return;
            }
            (MouseButton::Left, TabHit::Maximize) => {
                if let Some(w) = &self.window {
                    w.set_maximized(!w.is_maximized());
                }
                return;
            }
            (MouseButton::Left, TabHit::CloseWin) => {
                self.request_exit(event_loop);
                return;
            }
            (MouseButton::Left, TabHit::Drag) => {
                if let Some(w) = &self.window {
                    let _ = w.drag_window();
                }
                return;
            }
            _ => {}
        }

        if button == MouseButton::Left && self.show_toolbar {
            let tl = toolbar::compute_layout(tab_h, size.width, scale);
            if self.handle_toolbar_press(&tl, toolbar::hit_test(&tl, cx, cy)) {
                return;
            }
        }

        if button == MouseButton::Left && find_h > 0 {
            let fl = findbar::compute_layout(tab_h + tool_h, size.width, scale);
            if self.handle_findbar_press(&fl, findbar::hit_test(&fl, cx, cy), scale) {
                return;
            }
        }

        if button == MouseButton::Left && self.handle_sidebar_left_press(cx, cy) {
            return;
        }

        // Bound mouse buttons (Middle, Back, Forward) fire only over the document area.
        if cy >= top_off as f64 {
            let over_sidebar = self.window.as_ref().and_then(|w| self.sidebar_layout(w)).is_some_and(|sl| sl.rect.contains(cx, cy));
            if !over_sidebar {
                if let Some(mb) = keymap::mouse_button_from_winit(button) {
                    if let Some(act) = keys::lookup_mouse(
                        &self.key_bindings,
                        mb,
                        self.modifiers.control_key(),
                        self.modifiers.shift_key(),
                        self.modifiers.alt_key(),
                    ) {
                        self.run_action(event_loop, act);
                        return;
                    }
                }
            }
        }

        let mut redraw = just_closed_note_id.is_some() || self.blur_find_input();
        if self.page_box.focused {
            self.page_box.cancel();
            redraw = true;
        }
        if button == MouseButton::Left && cy >= top_off as f64 {
            if self.tabs.is_empty() {
                if let Some(idx) = self.empty_recent_card_at(cx, cy) {
                    self.open_recent_index(idx);
                }
            } else {
                self.handle_doc_left_press(cx, cy, just_closed_note_id);
            }
        }
        if redraw {
            self.request_redraw();
        }
    }

    fn handle_doc_plain_click(&mut self) {
        let (cx, cy) = self.cursor_pos;
        let hit_id = self.hit_test_annot(cx, cy);
        let mut redraw = self.clear_selection();
        if hit_id.is_none() {
            if let Some(target) = self.link_target_at(cx, cy) {
                self.activate_link_target(target);
                return;
            }
        }
        if let Some(tab) = self.tabs.active_tab_mut() {
            if tab.selected_annot != hit_id {
                tab.selected_annot = hit_id;
                redraw = true;
            }
        }
        if redraw {
            self.request_redraw();
        }
    }

    fn link_target_at(&self, mx: f64, my: f64) -> Option<LinkTarget> {
        let (page, px, py) = self.screen_to_page(mx, my, false)?;
        let doc = self.tabs.active_tab()?.document.as_deref()?;
        crash::guard_call(|| doc.link_at(page, px, py)).ok().flatten()
    }

    fn link_tooltip_at(&self, mx: f64, my: f64) -> Option<TooltipTarget> {
        let (page, px, py) = self.screen_to_page(mx, my, false)?;
        let doc = self.tabs.active_tab()?.document.as_deref()?;
        let (label, box_pts) = crash::guard_call(|| doc.link_hover_at(page, px, py)).ok().flatten()?;
        let rect = self.page_box_to_screen_rect(page, box_pts)?;
        Some(TooltipTarget::text(rect, label))
    }

    fn page_box_to_screen_rect(&self, page: usize, b: TextBox) -> Option<RectPx> {
        let w = self.window.as_ref()?;
        let size = w.inner_size();
        let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
        let top_off = tab_h + tool_h + find_h;
        let pdf_h = size.height.saturating_sub(top_off);
        let doc_x = self.doc_origin_x(w);
        let doc_w = size.width.saturating_sub(doc_x);
        let layout = self.layout.as_ref()?;
        let tab = self.tabs.active_tab()?;
        let pbox = layout.pages.iter().find(|p| p.page_index == page)?;
        let &(bw, bh) = tab.page_sizes.get(page)?;
        let (ubw, ubh) = if tab.rotation % 180 == 90 { (bh as f64, bw as f64) } else { (bw as f64, bh as f64) };
        let px0 = doc_x as f64 + layout::doc_item_window_x(doc_w, layout.max_width, pbox.left, tab.scroll_x) as f64;
        let py0 = (top_off as i64 + layout::doc_window_y(pdf_h, layout.total_height, tab.scroll_y) + pbox.top) as f64;
        let s = render_scale(tab.zoom_percent, w) as f64;
        let corners = [
            rotate_point(ubw, ubh, b.x as f64, b.y as f64, tab.rotation),
            rotate_point(ubw, ubh, (b.x + b.width) as f64, (b.y + b.height) as f64, tab.rotation),
        ];
        let x0 = (px0 + corners[0].0.min(corners[1].0) * s).floor().max(0.0) as u32;
        let y0 = (py0 + corners[0].1.min(corners[1].1) * s).floor().max(0.0) as u32;
        let x1 = (px0 + corners[0].0.max(corners[1].0) * s).ceil().max(0.0) as u32;
        let y1 = (py0 + corners[0].1.max(corners[1].1) * s).ceil().max(0.0) as u32;
        Some(RectPx { x: x0, y: y0, w: (x1.saturating_sub(x0)).max(8), h: (y1.saturating_sub(y0)).max(12) })
    }

    fn activate_link_target(&mut self, target: LinkTarget) {
        match target {
            LinkTarget::Url(url) => {
                if let Err(err) = menu::open_external_url(self.window.as_deref(), &url) {
                    self.last_error = Some(err);
                    self.update_title();
                    self.request_redraw();
                }
            }
            LinkTarget::Internal { page, y_pt } => {
                self.jump_to_page_offset(page, y_pt);
            }
            LinkTarget::OpenFile(path) => {
                if !path.exists() {
                    self.last_error = Some(format!("Linked file not found: {}", path.display()));
                    self.update_title();
                    self.request_redraw();
                    return;
                }
                self.open_path_opts(&path, false, true);
            }
        }
    }

    fn open_context_menu_at(&mut self, cx: f64, cy: f64) {
        let ix = cx.round() as i32;
        let iy = cy.round() as i32;
        self.context_pos = (ix, iy);
        let note_hit = self.hit_test_note_icon_at(cx, cy, false).map(|(id, _, _)| id);
        let hit = note_hit.or_else(|| self.hit_test_annot(cx, cy));
        if hit.is_none() {
            self.context_page_target = self.screen_to_page(cx, cy, false).map(|(p, _, py)| (p, py.max(0.0)));
            self.context_note_target = self.screen_to_page(cx, cy, false);
        } else {
            self.context_page_target = None;
            self.context_note_target = None;
        }
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.selected_annot = hit;
        }
        self.recolor_target = hit;
        self.open_menu_at(MenuAnchor::Context, ix, iy);
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_tool_panel_press(
        &mut self,
        button: MouseButton,
        cx: f64,
        cy: f64,
        tab_h: u32,
        win_w: u32,
        win_h: u32,
        scale: f64,
    ) -> bool {
        let Some(kind) = self.tool_panel.open_kind() else {
            return false;
        };
        if button != MouseButton::Left {
            self.tool_panel.close();
            self.request_redraw();
            return true;
        }
        let view = panel_view(&self.tool_colors, self.marker_tool, kind);
        let active_tool = view.tool;
        let hit = self.tool_panel.on_mouse_down(cx, cy, win_w, win_h, scale, view);
        match hit {
            PanelHit::SelectTool(tool) => {
                self.marker_tool = tool;
                self.update_cursor_icon();
                if self.tabs.active_tab().is_some_and(|t| t.selection.is_some()) {
                    self.create_annotation(tool);
                    self.tool_panel.close();
                } else {
                    self.request_redraw();
                }
            }
            PanelHit::Color(col) => {
                self.tool_colors.set_color_of(active_tool, col);
                if let Some(id) = self.tabs.active_tab().and_then(|t| t.selected_annot) {
                    let allow_saved = self.edit_saved_marks;
                    if let Some(tab) = self.tabs.active_tab_mut() {
                        tab.annots.recolor_editable(id, col, allow_saved);
                    }
                    self.update_title();
                } else if self.tabs.active_tab().is_some_and(|t| t.selection.is_some()) {
                    self.create_annotation(active_tool);
                    self.tool_panel.close();
                    return true;
                }
                self.request_redraw();
            }
            PanelHit::CustomColor => {
                let init = self.tool_colors.color_of(active_tool);
                if let Some(w) = self.window.as_ref().cloned() {
                    if let Some(col) = menu::choose_color_dialog(&w, init) {
                        self.tool_colors.set_color_of(active_tool, col);
                        if let Some(id) = self.tabs.active_tab().and_then(|t| t.selected_annot) {
                            let allow_saved = self.edit_saved_marks;
                            if let Some(tab) = self.tabs.active_tab_mut() {
                                tab.annots.recolor_editable(id, col, allow_saved);
                            }
                            self.update_title();
                        } else if self.tabs.active_tab().is_some_and(|t| t.selection.is_some()) {
                            self.create_annotation(active_tool);
                            self.tool_panel.close();
                            return true;
                        }
                        self.request_redraw();
                    }
                }
            }
            PanelHit::Thickness(w) => {
                self.tool_colors.set_thickness_of(active_tool, w);
                self.request_redraw();
            }
            PanelHit::ToggleMarkTextOnly => {
                let next = !self.tool_colors.mark_text_only();
                self.tool_colors.set_mark_text_only(next);
                self.update_cursor_icon();
                self.request_redraw();
            }
            PanelHit::Inside => {}
            PanelHit::Outside => {
                self.tool_panel.close();
                self.eat_release = true;
                if self.show_toolbar && !self.tabs.is_empty() {
                    let tl = toolbar::compute_layout(tab_h, win_w, scale);
                    match toolbar::hit_test(&tl, cx, cy) {
                        ToolbarHit::MarkerDrop if kind != PanelKind::Marker => {
                            self.open_panel_below(PanelKind::Marker, tl.marker_btn, scale);
                            return true;
                        }
                        ToolbarHit::PenDrop if kind != PanelKind::Pen => {
                            self.open_panel_below(PanelKind::Pen, tl.pen_btn, scale);
                            return true;
                        }
                        _ => {}
                    }
                }
                self.request_redraw();
            }
        }
        true
    }

    fn handle_doc_left_press(&mut self, cx: f64, cy: f64, just_closed_note_id: Option<u64>) {
        if let Some(grid) = &self.thumb_grid {
            if let (Some(w), Some(tab)) = (&self.window, self.tabs.active_tab()) {
                let size = w.inner_size();
                let scale = effective_scale(w);
                let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
                let top_off = tab_h + tool_h + find_h;
                let pdf_h = size.height.saturating_sub(top_off);
                let doc_x = self.doc_origin_x(w);
                let doc_w = size.width.saturating_sub(doc_x);
                if let Some(target) = grid.hit_test(cx, cy, doc_x, doc_w, top_off, pdf_h, tab.page_sizes.len(), scale) {
                    self.thumb_grid = None;
                    self.render_queue.cancel_thumbs();
                    self.jump_to_page(target);
                    self.update_cursor_icon();
                    self.request_redraw();
                }
            }
            return;
        }
        if self.split_view.is_some() {
            let over_r = self.split_view.as_ref().zip(self.window.as_ref()).map(|(sv, w)| {
                let size = w.inner_size();
                let scale = effective_scale(w);
                let doc_x = self.doc_origin_x(w);
                let doc_w = size.width.saturating_sub(doc_x);
                sv.is_over_right(cx, doc_x, doc_w, scale)
            });
            if let (Some(sv), Some(over_r)) = (&mut self.split_view, over_r) {
                if sv.focus_right != over_r {
                    sv.focus_right = over_r;
                    self.request_redraw();
                }
                if over_r {
                    return;
                }
            }
        }
        if self.is_freehand_active() {
            self.start_ink_drag(cx, cy);
            return;
        }
        if let Some((note_id, page, _)) = self.hit_test_note_icon_at(cx, cy, true) {
            self.open_or_start_drag_note(note_id, page, cx, cy, just_closed_note_id);
            return;
        }
        if self.try_handle_form_press(cx, cy) {
            return;
        }
        if self.forms.active_field.is_some() && self.forms.blur_text() {
            self.update_title();
            self.request_redraw();
        }
        let count = self.register_click(cx, cy);
        let hit = self.hit_test_doc(cx, cy, false);
        let Some((pos, over_text)) = hit else {
            self.drag_state = None;
            let hit_id = self.hit_test_annot(cx, cy);
            let mut redraw = self.clear_selection();
            if let Some(tab) = self.tabs.active_tab_mut() {
                if tab.selected_annot != hit_id {
                    tab.selected_annot = hit_id;
                    redraw = true;
                }
            }
            if redraw {
                self.request_redraw();
            }
            return;
        };

        if count == 2 && over_text {
            let sel = self.page_texts.get(&pos.page).and_then(|pt| selection::word_range_at(pt, pos.page, pos.char_idx));
            if let Some(tab) = self.tabs.active_tab_mut() {
                tab.selection = sel;
                tab.selected_annot = None;
            }
            self.drag_state = None;
            self.retain_needed_page_texts();
            self.request_redraw();
        } else if count >= 3 && over_text {
            let sel = self.page_texts.get(&pos.page).and_then(|pt| selection::line_range_at(pt, pos.page, pos.char_idx));
            if let Some(tab) = self.tabs.active_tab_mut() {
                tab.selection = sel;
                tab.selected_annot = None;
            }
            self.drag_state = None;
            self.retain_needed_page_texts();
            self.request_redraw();
        } else {
            self.drag_state = Some(DragState { anchor: pos, press_px: (cx, cy), active: false });
        }
    }

    fn register_click(&mut self, cx: f64, cy: f64) -> u8 {
        let now = Instant::now();
        let next = match self.last_click {
            Some((prev_t, px, py, prev_c))
                if now.duration_since(prev_t).as_millis() <= 500
                    && (cx - px).abs() <= 5.0
                    && (cy - py).abs() <= 5.0 =>
            {
                (prev_c % 3) + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, cx, cy, next));
        next
    }

    fn handle_cursor_move(&mut self, x: f64, y: f64) {
        if self.settings_panel.is_none()
            && self.shortcuts_panel.is_none()
            && self.extract_panel.is_none()
            && !self.popup_menu.is_open()
            && !self.tool_panel.is_open()
        {
            if let Some(w) = &self.window {
                if !w.is_maximized() {
                    let size = w.inner_size();
                    let scale = effective_scale(w);
                    if let Some(dir) = resize_direction_at(x, y, size.width, size.height, scale) {
                        let icon = match dir {
                            winit::window::ResizeDirection::North => CursorIcon::NResize,
                            winit::window::ResizeDirection::South => CursorIcon::SResize,
                            winit::window::ResizeDirection::East => CursorIcon::EResize,
                            winit::window::ResizeDirection::West => CursorIcon::WResize,
                            winit::window::ResizeDirection::NorthWest => CursorIcon::NwResize,
                            winit::window::ResizeDirection::NorthEast => CursorIcon::NeResize,
                            winit::window::ResizeDirection::SouthWest => CursorIcon::SwResize,
                            winit::window::ResizeDirection::SouthEast => CursorIcon::SeResize,
                        };
                        self.set_cursor_icon(icon);
                        return;
                    }
                }
            }
        }
        if self.error_modal.is_some() {
            if let Some(w) = &self.window {
                let size = w.inner_size();
                let scale = effective_scale(w);
                let (_, ok_r) = error_modal_geom(size.width, size.height, scale);
                let next = ok_r.contains(x, y);
                if next != self.error_modal_hover {
                    self.error_modal_hover = next;
                    w.request_redraw();
                }
            }
            self.set_cursor_icon(CursorIcon::Default);
            return;
        }
        if self.default_reader_modal_open {
            if let Some(w) = &self.window {
                let size = w.inner_size();
                let scale = effective_scale(w);
                let (_, yes_r, no_r) = default_reader_modal_geom(size.width, size.height, scale);
                let next = if yes_r.contains(x, y) {
                    Some(true)
                } else if no_r.contains(x, y) {
                    Some(false)
                } else {
                    None
                };
                if next != self.default_reader_hover {
                    self.default_reader_hover = next;
                    w.request_redraw();
                }
            }
            self.set_cursor_icon(CursorIcon::Default);
            return;
        }
        if let Some(sp) = &mut self.settings_panel {
            let tip_changed = self.tooltip.take().is_some();
            let mut over_text = false;
            if let Some(w) = &self.window {
                let size = w.inner_size();
                let res = sp.on_mouse_move(x, y, size.width, size.height, effective_scale(w), &self.prefs);
                over_text = res.over_text_input;
                if res.redraw || tip_changed {
                    w.request_redraw();
                }
            }
            self.set_cursor_icon(if over_text { CursorIcon::Text } else { CursorIcon::Default });
            return;
        }
        if let Some(panel) = &mut self.shortcuts_panel {
            let tip_changed = self.tooltip.take().is_some();
            if let Some(w) = &self.window {
                let size = w.inner_size();
                if panel.on_mouse_move(x, y, size.width, size.height, effective_scale(w), &self.key_bindings, self.text.as_mut()) || tip_changed {
                    w.request_redraw();
                }
            }
            self.set_cursor_icon(CursorIcon::Default);
            return;
        }
        if let Some(panel) = &mut self.extract_panel {
            let tip_changed = self.tooltip.take().is_some();
            if let Some(w) = &self.window {
                let size = w.inner_size();
                if panel.on_mouse_move(x, y, size.width, size.height, effective_scale(w)) || tip_changed {
                    w.request_redraw();
                }
            }
            self.set_cursor_icon(CursorIcon::Default);
            return;
        }
        if let Some(kind) = self.tool_panel.open_kind() {
            let mut redraw = false;
            if let Some(w) = &self.window {
                let size = w.inner_size();
                let scale = effective_scale(w);
                let view = panel_view(&self.tool_colors, self.marker_tool, kind);
                let (changed, new_thick) = self.tool_panel.on_mouse_move(x, y, size.width, size.height, scale, view);
                if let Some(t) = new_thick {
                    let tool = self.active_panel_tool(kind);
                    self.tool_colors.set_thickness_of(tool, t);
                }
                redraw = changed || new_thick.is_some();
            }
            if self.update_tooltip_at(x, y) || redraw {
                self.request_redraw();
            }
            self.set_cursor_icon(CursorIcon::Default);
            return;
        }
        if self.popup_menu.is_open() {
            let mut redraw = false;
            if let Some(w) = &self.window {
                let size = w.inner_size();
                let scale = effective_scale(w);
                redraw = self.popup_menu.on_mouse_move(x, y, size.width, size.height, scale, self.text.as_mut());
            }
            let next_tip = self
                .popup_menu
                .hovered_search_browser_rect(x, y)
                .and_then(|r| {
                    self.selected_text_cached()
                        .map(|s| TooltipTarget::text(r, search_web::tooltip_preview_40(&s)))
                })
                .or_else(|| {
                    self.popup_menu
                        .hovered_recent_index(x, y)
                        .and_then(|(r, idx)| {
                            self.recent_cache
                                .get(idx)
                                .map(|p| {
                                    let s = p.to_string_lossy();
                                    TooltipTarget::text(r, s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
                                })
                        })
                })
                .or_else(|| {
                    self.tabs
                        .active_tab()
                        .filter(|t| !t.supports_annotations || !t.supports_text)
                        .and_then(|t| {
                            self.popup_menu
                                .hovered_disabled_for_file(x, y, t.supports_text, t.supports_annotations)
                                .map(|r| TooltipTarget::text(r, "Not available for this file type".to_string()))
                        })
                });
            if next_tip != self.tooltip {
                self.tooltip = next_tip;
                redraw = true;
            }
            if redraw {
                self.request_redraw();
            }
            self.set_cursor_icon(CursorIcon::Default);
            return;
        }
        if let Some(mut ed) = self.note_editor.take() {
            if let Some(w) = self.window.as_ref().cloned() {
                let size = w.inner_size();
                let scale = effective_scale(&w);
                let (tab_h, tool_h, find_h) = self.top_bars(&w, size.height);
                let top_off = tab_h + tool_h + find_h;
                let anchor = self.note_anchor_rect(ed.annot_id).unwrap_or(RectPx { x: 40, y: top_off + 20, w: 22, h: 22 });
                let (moved, slider_sz) = ed.on_mouse_move(x, y, anchor, top_off, size.width, size.height, scale, self.text.as_mut());
                let over_ed = ed.contains(x, y, anchor, top_off, size.width, size.height, scale);
                if let Some(sz) = slider_sz {
                    self.tool_colors.set_note_size(sz);
                    self.sync_note_editor_live(&ed);
                }
                self.note_editor = Some(ed);
                if over_ed {
                    let cleared = self.clear_bar_hovers();
                    if moved || cleared {
                        self.request_redraw();
                    }
                    self.tooltip = None;
                    self.set_cursor_icon(CursorIcon::Default);
                    return;
                }
                if moved {
                    self.request_redraw();
                }
            } else {
                self.note_editor = Some(ed);
            }
        }
        if self.note_drag.is_some() {
            if self.tooltip.take().is_some() {
                self.request_redraw();
            }
            self.handle_note_drag_move(x, y);
            return;
        }
        if self.sidebar.resizing {
            if let Some(w) = self.window.as_ref().cloned() {
                let size = w.inner_size();
                if self.sidebar.set_width_from_x(x, size.width, effective_scale(&w)) {
                    self.clamp_scroll_and_page();
                    self.request_redraw();
                }
            }
            self.set_cursor_icon(CursorIcon::EwResize);
            return;
        }
        if self.ink_drag.is_some() {
            if self.tooltip.take().is_some() {
                self.request_redraw();
            }
            self.handle_ink_drag_move(x, y);
            return;
        }
        if self.drag_state.is_some() {
            if self.tooltip.take().is_some() {
                self.request_redraw();
            }
            self.handle_drag_move(x, y);
            return;
        }
        let bar_changed = self.update_bar_hovers(x, y);
        let side_changed = self.update_sidebar_hover(x, y);
        let thumb_changed = self.update_thumb_hover(x, y);
        let empty_changed = if self.tabs.is_empty() && self.active_flow_open.is_none() {
            let next_hov = self.empty_recent_card_at(x, y);
            let ch = self.empty_recent_hover != next_hov;
            self.empty_recent_hover = next_hov;
            ch
        } else {
            false
        };
        let tip_changed = self.update_tooltip_at(x, y);
        if bar_changed || side_changed || thumb_changed || empty_changed || tip_changed {
            self.request_redraw();
        }
        if let Some(sl) = self.window.as_ref().and_then(|w| self.sidebar_layout(w)) {
            if sl.is_on_resize_edge(x, y) {
                self.set_cursor_icon(CursorIcon::EwResize);
                return;
            }
            if sl.rect.contains(x, y) {
                self.set_cursor_icon(CursorIcon::Default);
                return;
            }
        }
        self.update_cursor_icon_at(x, y);
        self.retain_needed_page_texts();
    }

    fn clear_bar_hovers(&mut self) -> bool {
        let mut changed = false;
        if self.toolbar_hover.take().is_some() {
            changed = true;
        }
        if self.findbar_hover.take().is_some() {
            changed = true;
        }
        if self.tabbar_hover != TabHover::default() {
            self.tabbar_hover = TabHover::default();
            changed = true;
        }
        if self.sidebar.hover_row.take().is_some() {
            changed = true;
        }
        if self.sidebar.hover_tab.take().is_some() {
            changed = true;
        }
        if self.empty_recent_hover.take().is_some() {
            changed = true;
        }
        changed
    }

    fn clear_all_hover_states(&mut self) -> bool {
        let mut changed = self.clear_bar_hovers();
        if self.tool_panel.clear_hover() {
            changed = true;
        }
        if let Some(sp) = &mut self.settings_panel {
            if sp.clear_hover() {
                changed = true;
            }
        }
        if let Some(panel) = &mut self.shortcuts_panel {
            if panel.clear_hover() {
                changed = true;
            }
        }
        if let Some(panel) = &mut self.extract_panel {
            if panel.clear_hover() {
                changed = true;
            }
        }
        if let Some(ed) = &mut self.note_editor {
            if ed.clear_hover() {
                changed = true;
            }
        }
        changed
    }

    fn update_bar_hovers(&mut self, x: f64, y: f64) -> bool {
        let Some(w) = &self.window else { return false };
        let size = w.inner_size();
        let scale = effective_scale(w);
        let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);

        let next_tab = match tabbar::hit_test(x, y, size.width, scale, self.tabs.len()) {
            TabHit::Tab(i) => TabHover { tab: Some(i), close: None, ctrl: None },
            TabHit::Close(i) => TabHover { tab: Some(i), close: Some(i), ctrl: None },
            h @ (TabHit::Menu | TabHit::Minimize | TabHit::Maximize | TabHit::CloseWin) => {
                TabHover { tab: None, close: None, ctrl: Some(h) }
            }
            TabHit::Drag | TabHit::None => TabHover::default(),
        };

        let next_tool = if self.show_toolbar {
            let tl = toolbar::compute_layout(tab_h, size.width, scale);
            let info = self.toolbar_info();
            match toolbar::hit_test(&tl, x, y) {
                ToolbarHit::Menu => Some(ToolbarHit::Menu),
                ToolbarHit::PrevPage if info.can_prev => Some(ToolbarHit::PrevPage),
                ToolbarHit::NextPage if info.can_next => Some(ToolbarHit::NextPage),
                ToolbarHit::ZoomMenu if info.has_doc => Some(ToolbarHit::ZoomMenu),
                ToolbarHit::Marker if info.has_doc && info.can_annotate => Some(ToolbarHit::Marker),
                ToolbarHit::MarkerDrop if info.has_doc && info.can_annotate => Some(ToolbarHit::MarkerDrop),
                ToolbarHit::Pen if info.has_doc && info.can_annotate => Some(ToolbarHit::Pen),
                ToolbarHit::PenDrop if info.has_doc && info.can_annotate => Some(ToolbarHit::PenDrop),
                ToolbarHit::Find if info.has_doc && info.can_text => Some(ToolbarHit::Find),
                ToolbarHit::WebSearch if info.has_doc && info.can_text => Some(ToolbarHit::WebSearch),
                ToolbarHit::RotateLeft if info.has_doc => Some(ToolbarHit::RotateLeft),
                ToolbarHit::Rotate if info.has_doc => Some(ToolbarHit::Rotate),
                ToolbarHit::Print if info.has_doc => Some(ToolbarHit::Print),
                ToolbarHit::Overflow => Some(ToolbarHit::Overflow),
                _ => None,
            }
        } else {
            None
        };

        let next_find = if find_h > 0 {
            let fl = findbar::compute_layout(tab_h + tool_h, size.width, scale);
            let has_matches = self.tabs.active_tab().and_then(|t| t.find.as_ref()).is_some_and(|f| !f.matches.is_empty());
            match findbar::hit_test(&fl, x, y) {
                FindBarHit::Prev if has_matches => Some(FindBarHit::Prev),
                FindBarHit::Next if has_matches => Some(FindBarHit::Next),
                FindBarHit::CaseToggle => Some(FindBarHit::CaseToggle),
                FindBarHit::Close => Some(FindBarHit::Close),
                _ => None,
            }
        } else {
            None
        };

        let changed = next_tab != self.tabbar_hover
            || next_tool != self.toolbar_hover
            || next_find != self.findbar_hover;
        self.tabbar_hover = next_tab;
        self.toolbar_hover = next_tool;
        self.findbar_hover = next_find;
        changed
    }

    fn update_sidebar_hover(&mut self, x: f64, y: f64) -> bool {
        let Some(sl) = self.window.as_ref().and_then(|w| self.sidebar_layout(w)) else {
            return false;
        };
        let active_path = self.tabs.active_tab().map(|t| t.path.as_path());
        let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
        let next_tab = SidebarTab::ALL
            .iter()
            .enumerate()
            .find_map(|(i, tab)| sl.tab_rects[i].contains(x, y).then_some(*tab));
        let next_row = sidebar::hover_visual_row(&sl, &self.sidebar, active_path, bms, x, y);
        let changed = self.sidebar.hover_tab != next_tab || self.sidebar.hover_row != next_row;
        self.sidebar.hover_tab = next_tab;
        self.sidebar.hover_row = next_row;
        changed
    }

    fn update_tooltip_at(&mut self, x: f64, y: f64) -> bool {
        let new_tip = self.compute_tooltip_at(x, y);
        if new_tip != self.tooltip {
            self.tooltip = new_tip;
            return true;
        }
        false
    }

    fn compute_tooltip_at(&mut self, x: f64, y: f64) -> Option<TooltipTarget> {
        let w = self.window.as_ref()?.clone();
        if self.popup_menu.is_open() {
            return None;
        }
        let size = w.inner_size();
        let scale = effective_scale(&w);
        if let Some(kind) = self.tool_panel.open_kind() {
            let view = panel_view(&self.tool_colors, self.marker_tool, kind);
            let (tool, rect) = self.tool_panel.hovered_tool_tab(size.width, size.height, scale, view)?;
            return tooltip::from_tool_kind(tool, rect);
        }
        let (tab_h, _, _) = self.top_bars(&w, size.height);
        if self.show_toolbar {
            let tl = toolbar::compute_layout(tab_h, size.width, scale);
            let hit = toolbar::hit_test(&tl, x, y);
            let no_annot = self.tabs.active_tab().is_some_and(|t| !t.supports_annotations);
            let no_text = self.tabs.active_tab().is_some_and(|t| !t.supports_text);
            if no_annot || no_text {
                let disabled_rect = match hit {
                    ToolbarHit::Marker if no_annot => Some(tl.marker_btn),
                    ToolbarHit::MarkerDrop if no_annot => Some(tl.marker_drop_btn),
                    ToolbarHit::Pen if no_annot => Some(tl.pen_btn),
                    ToolbarHit::PenDrop if no_annot => Some(tl.pen_drop_btn),
                    ToolbarHit::Find if no_text => Some(tl.find_btn),
                    _ => None,
                };
                if let Some(r) = disabled_rect {
                    return Some(TooltipTarget::text(r, "Not available for this file type".to_string()));
                }
            }
            if let Some(tip) = tooltip::from_toolbar(&tl, hit) {
                return Some(tip);
            }
        }
        if self.tabs.is_empty() && self.active_flow_open.is_none() {
            if let Some((rect, path)) = self.empty_recent_card_info_at(x, y) {
                let s = path.to_string_lossy();
                return Some(TooltipTarget::text(rect, s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()));
            }
        }
        if let Some(sl) = self.sidebar_layout(&w) {
            if sl.rect.contains(x, y) {
                let active_path = self.tabs.active_tab().map(|t| t.path.as_path());
                let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
                if let Some(v_idx) = sidebar::hover_visual_row(&sl, &self.sidebar, active_path, bms, x, y) {
                    return sidebar::tooltip_for_visual_row(&sl, &self.sidebar, active_path, bms, v_idx, self.text.as_mut());
                }
                return None;
            }
        }
        if let Some((note_id, _, rect)) = self.hit_test_note_icon_at(x, y, true) {
            if let Some(a) = self.tabs.active_tab().and_then(|t| t.annots.get(note_id)) {
                return Some(tooltip::from_note(rect, &a.note_text));
            }
        }
        if let Some(tip) = self.link_tooltip_at(x, y) {
            return Some(tip);
        }
        None
    }

    fn handle_note_editor_press(
        &mut self,
        button: MouseButton,
        cx: f64,
        cy: f64,
        top_off: u32,
        win_w: u32,
        win_h: u32,
        scale: f64,
    ) -> (bool, Option<u64>) {
        let Some(mut ed) = self.note_editor.take() else { return (false, None) };
        let anchor = self.note_anchor_rect(ed.annot_id).unwrap_or(RectPx { x: 40, y: top_off + 20, w: 22, h: 22 });
        let ev = ed.on_mouse_down(button, cx, cy, anchor, top_off, win_w, win_h, scale, self.text.as_mut());
        match ev {
            NoteEditorEvent::Outside => {
                self.note_editor = Some(ed);
                let closed_id = self.close_note_editor();
                self.request_redraw();
                (false, closed_id)
            }
            NoteEditorEvent::OpenColorPicker(btn) => {
                self.recolor_target = Some(ed.annot_id);
                self.note_editor = Some(ed);
                self.open_menu_at(MenuAnchor::ColorPicker, btn.x as i32, (btn.y + btn.h) as i32 + 2);
                (true, None)
            }
            NoteEditorEvent::Delete => {
                let id = ed.annot_id;
                let draft = ed.is_new_draft;
                if let Some(tab) = self.tabs.active_tab_mut() {
                    if draft {
                        tab.annots.discard_new_draft(id);
                    } else {
                        tab.annots.delete_editable(id, self.edit_saved_marks);
                    }
                    if tab.selected_annot == Some(id) {
                        tab.selected_annot = None;
                    }
                }
                self.update_title();
                self.request_redraw();
                (true, None)
            }
            NoteEditorEvent::TextChanged | NoteEditorEvent::TextBoxChanged | NoteEditorEvent::KindChanged(_) => {
                self.sync_note_editor_live(&ed);
                self.note_editor = Some(ed);
                self.request_redraw();
                (true, None)
            }
            NoteEditorEvent::SizeChanged(sz) => {
                self.tool_colors.set_note_size(sz);
                self.sync_note_editor_live(&ed);
                self.note_editor = Some(ed);
                self.request_redraw();
                (true, None)
            }
            NoteEditorEvent::Redraw => {
                self.note_editor = Some(ed);
                self.request_redraw();
                (true, None)
            }
            NoteEditorEvent::Close => {
                self.note_editor = Some(ed);
                self.close_note_editor();
                self.request_redraw();
                (true, None)
            }
            NoteEditorEvent::Handled => {
                self.note_editor = Some(ed);
                (true, None)
            }
        }
    }

    fn screen_to_page_of(&self, page: usize, mx: f64, my: f64) -> Option<(f32, f32)> {
        let w = self.window.as_ref()?;
        let size = w.inner_size();
        let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
        let top_off = tab_h + tool_h + find_h;
        let pdf_h = size.height.saturating_sub(top_off);
        let doc_x = self.doc_origin_x(w);
        let doc_w = size.width.saturating_sub(doc_x);
        let layout = self.layout.as_ref()?;
        let tab = self.tabs.active_tab()?;
        let pbox = layout.pages.iter().find(|p| p.page_index == page)?;
        let &(bw, bh) = tab.page_sizes.get(page)?;
        let page_x = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, pbox.left, tab.scroll_x));
        let page_y = clamp_i32(layout::doc_window_y(pdf_h, layout.total_height, tab.scroll_y) + pbox.top);
        let pdf_scale = render_scale(tab.zoom_percent, w);
        let lx = (mx - page_x as f64).clamp(0.0, pbox.width as f64);
        let ly = ((my - top_off as f64) - page_y as f64).clamp(0.0, pbox.height as f64);
        Some(selection::screen_to_page_points(bw, bh, lx, ly, tab.rotation, pdf_scale))
    }

    fn hit_test_note_icon_at(&self, mx: f64, my: f64, allow_locked: bool) -> Option<(u64, usize, RectPx)> {
        let w = self.window.as_ref()?;
        let size = w.inner_size();
        let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
        let top_off = tab_h + tool_h + find_h;
        let pdf_h = size.height.saturating_sub(top_off);
        let doc_x = self.doc_origin_x(w);
        let doc_w = size.width.saturating_sub(doc_x);
        if my < top_off as f64 || mx < doc_x as f64 {
            return None;
        }
        let layout = self.layout.as_ref()?;
        let tab = self.tabs.active_tab()?;
        let (win_y0, win_y1) = visible_doc_span(pdf_h, layout.total_height, tab.scroll_y);
        let doc_win_y = layout::doc_window_y(pdf_h, layout.total_height, tab.scroll_y);
        let pdf_scale = render_scale(tab.zoom_percent, w);
        let ui_scale = effective_scale(w);

        for p in layout.visible_pages(win_y0, win_y1) {
            let Some(&(bw, bh)) = tab.page_sizes.get(p.page_index) else { continue };
            let px = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, tab.scroll_x));
            let py = clamp_i32(top_off as i64 + doc_win_y + p.top);
            for a in tab.annots.items().iter().rev() {
                if a.page != p.page_index || a.state == AnnotState::Deleted || !a.kind.is_note_like() {
                    continue;
                }
                if !allow_locked && !self.edit_saved_marks && a.is_saved() {
                    continue;
                }
                if a.kind == AnnotKind::TextBox {
                    if let Some((pt_x, pt_y)) = self.screen_to_page_of(p.page_index, mx, my) {
                        let tol = (6.0 / pdf_scale).max(4.0);
                        let editable = self.edit_saved_marks || !a.is_saved();
                        if annot::hit_test_textbox(a.note_pos, a.box_size, (pt_x, pt_y), tol, editable) != annot::TextBoxHit::None {
                            let b = TextBox { x: a.note_pos.0, y: a.note_pos.1, width: a.box_size.0, height: a.box_size.1 };
                            let (rx, ry, rw, rh) = find::rotated_match_rect(bw, bh, b, tab.rotation, pdf_scale);
                            return Some((a.id, a.page, RectPx { x: (px + rx).max(0) as u32, y: (py + ry).max(0) as u32, w: rw.max(1) as u32, h: rh.max(1) as u32 }));
                        }
                    }
                    continue;
                }
                let (ax, ay, sz) = annot::note_icon_screen_box(px, py, bw, bh, tab.rotation, pdf_scale, ui_scale, a.note_pos, a.note_size);
                if annot::note_icon_contains(ax, ay, sz, mx, my) {
                    return Some((a.id, a.page, RectPx { x: ax.max(0) as u32, y: ay.max(0) as u32, w: sz, h: sz }));
                }
            }
        }
        None
    }

    fn open_or_start_drag_note(&mut self, note_id: u64, page: usize, cx: f64, cy: f64, just_closed_note_id: Option<u64>) {
        let _ = self.clear_selection();
        let Some((orig_pos, orig_box, kind, saved)) = self.tabs.active_tab().and_then(|t| {
            t.annots.get(note_id).map(|a| (a.note_pos, a.box_size, a.kind, a.is_saved()))
        }) else {
            return;
        };
        let decision = annot::decide_note_press(note_id, just_closed_note_id, saved, self.edit_saved_marks);
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.selected_annot = if decision.can_move { Some(note_id) } else { None };
        }
        let pdf_scale = self
            .window
            .as_ref()
            .zip(self.tabs.active_tab())
            .map_or(1.0, |(w, t)| render_scale(t.zoom_percent, w));
        let page_pt = self.screen_to_page_of(page, cx, cy);
        let resize_corner = if kind == AnnotKind::TextBox && decision.can_move {
            page_pt.and_then(|pt| {
                match annot::hit_test_textbox(orig_pos, orig_box, pt, (6.0 / pdf_scale).max(4.0), true) {
                    annot::TextBoxHit::Corner(c) => Some(c),
                    _ => None,
                }
            })
        } else {
            None
        };
        let grab_offset_pt = page_pt.map_or((0.0, 0.0), |(sx, sy)| (orig_pos.0 - sx, orig_pos.1 - sy));
        self.note_drag = Some(NoteDrag {
            id: note_id,
            page,
            orig_pos,
            orig_box,
            resize_corner,
            grab_offset_pt,
            press_px: (cx, cy),
            moved: false,
            decision,
        });
        self.request_redraw();
    }

    fn handle_note_drag_move(&mut self, x: f64, y: f64) {
        let Some(drag) = &self.note_drag else { return };
        let dist_sq = (x - drag.press_px.0).powi(2) + (y - drag.press_px.1).powi(2);
        if !drag.moved && dist_sq <= 16.0 {
            return;
        }
        let (id, page, offset, can_move, corner, orig_pos, orig_box) = (
            drag.id,
            drag.page,
            drag.grab_offset_pt,
            drag.decision.can_move,
            drag.resize_corner,
            drag.orig_pos,
            drag.orig_box,
        );
        if let Some(d) = &mut self.note_drag {
            d.moved = true;
        }
        if !can_move {
            return;
        }
        let Some((px, py)) = self.screen_to_page_of(page, x, y) else { return };
        if let Some(tab) = self.tabs.active_tab_mut() {
            let &(bw, bh) = tab.page_sizes.get(page).unwrap_or(&(600.0, 800.0));
            if let Some(c) = corner {
                let (npos, mut nsz) = annot::resize_textbox(orig_pos, orig_box, c, (px.clamp(0.0, bw), py.clamp(0.0, bh)));
                if let Some(a) = tab.annots.get(id) {
                    let auto_h = measure_textbox_height_pt(&a.note_text, nsz.0, a.font_size);
                    if auto_h > nsz.1 {
                        nsz.1 = auto_h;
                    }
                }
                if tab.annots.resize_textbox_live(id, npos, nsz) {
                    self.request_redraw();
                }
                return;
            }
            let (side_w, side_h) = tab.annots.get(id).map_or((annot::DEFAULT_NOTE_SIZE_PT, annot::DEFAULT_NOTE_SIZE_PT), |a| {
                if a.kind == AnnotKind::TextBox { a.box_size } else { (a.note_size, a.note_size) }
            });
            let nx = (px + offset.0).clamp(0.0, (bw - side_w).max(0.0));
            let ny = (py + offset.1).clamp(0.0, (bh - side_h).max(0.0));
            if tab.annots.move_note_live(id, (nx, ny)) {
                self.request_redraw();
            }
        }
    }

    fn start_ink_drag(&mut self, cx: f64, cy: f64) {
        let Some(window) = &self.window else { return };
        let Some(tab) = self.tabs.active_tab() else { return };
        let scale = render_scale(tab.zoom_percent, window);
        let is_highlighter = self.marker_mode;
        let mut page_strokes: BTreeMap<usize, Vec<Vec<(f32, f32)>>> = BTreeMap::new();
        let active_page = if let Some((page, px, py)) = self.screen_to_page(cx, cy, false) {
            page_strokes.insert(page, vec![vec![(px, py)]]);
            Some(page)
        } else {
            None
        };
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.selected_annot = None;
            tab.selection = None;
        }
        self.ink_drag = Some(InkDrag { page_strokes, active_page, scale, is_highlighter });
        self.request_redraw();
    }

    fn handle_ink_drag_move(&mut self, x: f64, y: f64) {
        let scale = self.ink_drag.as_ref().map_or(1.0, |d| d.scale);
        let hit = self.screen_to_page(x, y, false);
        let Some(drag) = self.ink_drag.as_mut() else { return };
        match hit {
            Some((page, px, py)) => {
                if drag.active_page == Some(page) {
                    if let Some(last_stroke) = drag.page_strokes.get_mut(&page).and_then(|v| v.last_mut()) {
                        if let Some(&prev) = last_stroke.last() {
                            if ink::should_keep_point(prev, (px, py), scale) {
                                last_stroke.push((px, py));
                                self.request_redraw();
                            }
                        }
                    }
                } else {
                    drag.page_strokes.entry(page).or_default().push(vec![(px, py)]);
                    drag.active_page = Some(page);
                    self.request_redraw();
                }
            }
            None => {
                drag.active_page = None;
            }
        }
    }

    fn finish_ink_drag(&mut self, drag: InkDrag) {
        let pages: Vec<(usize, Vec<Vec<(f32, f32)>>)> = drag.page_strokes.into_iter().collect();
        if pages.is_empty() {
            return;
        }
        let tool = if drag.is_highlighter { AnnotKind::Highlight } else { AnnotKind::Ink };
        let color = self.tool_colors.color_of(tool);
        let thickness = self.tool_colors.thickness_of(tool);
        self.tool_colors.record_recent(color);
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.selected_annot = None;
            tab.annots.create_ink_from_pages_ext(color, thickness, drag.is_highlighter, pages);
        }
        self.update_title();
        self.request_redraw();
    }

    fn handle_drag_move(&mut self, x: f64, y: f64) {
        let Some(window) = &self.window else { return };
        let size = window.inner_size();
        let scale = window.scale_factor();
        let (tab_h, tool_h, find_h) = self.top_bars(window, size.height);
        let top_off = (tab_h + tool_h + find_h) as f64;
        let doc_x = self.doc_origin_x(window) as f64;
        let step = (24.0 * scale).round().max(1.0) as i32;

        let dx = if x < doc_x { -step } else if x > size.width as f64 { step } else { 0 };
        let dy = if y < top_off { -step } else if y > size.height as f64 { step } else { 0 };
        if dx != 0 || dy != 0 {
            self.scroll_by(dx, dy);
        }

        let Some(drag) = &self.drag_state else { return };
        let dist_sq = (x - drag.press_px.0).powi(2) + (y - drag.press_px.1).powi(2);
        let active_now = drag.active || dist_sq >= 9.0;
        if !active_now {
            return;
        }
        let anchor = drag.anchor;
        if let Some(drag_mut) = &mut self.drag_state {
            drag_mut.active = true;
        }
        if let Some((pos, _)) = self.hit_test_doc(x, y, true) {
            if let Some(tab) = self.tabs.active_tab_mut() {
                tab.selection = Some(TextSelection { anchor, active: pos });
                tab.selected_annot = None;
            }
            self.set_cursor_icon(CursorIcon::Text);
            self.retain_needed_page_texts();
            self.request_redraw();
        }
    }

    fn set_cursor_icon(&mut self, icon: CursorIcon) {
        if self.cursor_kind != icon {
            self.cursor_kind = icon;
            if let Some(w) = &self.window {
                w.set_cursor(icon);
            }
        }
    }

    fn update_cursor_icon(&mut self) {
        let (x, y) = self.cursor_pos;
        self.update_cursor_icon_at(x, y);
    }

    fn update_cursor_icon_at(&mut self, x: f64, y: f64) {
        if self.is_freehand_active() {
            let in_doc = self.window.as_ref().is_some_and(|w| {
                let size = w.inner_size();
                let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
                let doc_x = self.doc_origin_x(w) as f64;
                y >= (tab_h + tool_h + find_h) as f64 && x >= doc_x && y < size.height as f64 && x < size.width as f64
            });
            self.set_cursor_icon(if in_doc { CursorIcon::Crosshair } else { CursorIcon::Default });
            return;
        }
        if self.tabs.is_empty() && self.active_flow_open.is_none() && self.empty_recent_card_at(x, y).is_some() {
            self.set_cursor_icon(CursorIcon::Pointer);
            return;
        }
        if self.thumb_grid.is_some() {
            let over = self.thumb_grid.as_ref().is_some_and(|g| g.hover.is_some());
            self.set_cursor_icon(if over { CursorIcon::Pointer } else { CursorIcon::Default });
            return;
        }
        if self.hit_test_note_icon_at(x, y, true).is_some() || self.link_target_at(x, y).is_some() {
            self.set_cursor_icon(CursorIcon::Pointer);
            return;
        }
        if let Some((page, px, py)) = self.screen_to_page(x, y, false) {
            if let Some(fid) = self.forms.hit_test(page, px, py) {
                if let Some(f) = self.forms.get(fid) {
                    let ic = match f.kind {
                        acroform::FormFieldKind::Text { .. } if !f.read_only => CursorIcon::Text,
                        acroform::FormFieldKind::Checkbox | acroform::FormFieldKind::Radio if !f.read_only => CursorIcon::Pointer,
                        _ => CursorIcon::Default,
                    };
                    self.set_cursor_icon(ic);
                    return;
                }
            }
        }
        let supports_text = self.tabs.active_tab().is_some_and(|t| t.supports_text);
        let over_text = supports_text && self.hit_test_doc(x, y, false).is_some_and(|(_, over)| over);
        self.set_cursor_icon(if over_text { CursorIcon::Text } else { CursorIcon::Default });
    }

    fn ensure_page_text(&mut self, page: usize) -> Option<&PageText> {
        if !self.page_texts.contains_key(&page) {
            let doc = self.tabs.active_tab()?.document.as_deref()?;
            match crash::guard_call(|| doc.page_text(page)) {
                Ok(Ok(text)) => {
                    self.page_texts.insert(page, text);
                }
                Ok(Err(_)) => return None,
                Err(err) => {
                    self.fail_active_tab(err);
                    return None;
                }
            }
        }
        self.page_texts.get(&page)
    }

    fn retain_needed_page_texts(&mut self) {
        let (Some(window), Some(layout), Some(tab)) = (&self.window, &self.layout, self.tabs.active_tab()) else {
            self.page_texts.clear();
            return;
        };
        let (_, pdf_h) = self.viewport_size(window);
        let (win_y0, win_y1) = visible_doc_span(pdf_h, layout.total_height, tab.scroll_y);
        let visible = layout.visible_pages(win_y0, win_y1);
        let sel_range = tab.selection.map(|s| {
            let (a, b) = s.ordered();
            (a.page, b.page)
        });
        let drag_page = self.drag_state.as_ref().map(|d| d.anchor.page);

        self.page_texts.retain(|&page, _| {
            visible.iter().any(|p| p.page_index == page)
                || sel_range.is_some_and(|(p0, p1)| page >= p0 && page <= p1)
                || drag_page == Some(page)
        });
    }

    fn screen_to_page(&self, mx: f64, my: f64, clamp_outside: bool) -> Option<(usize, f32, f32)> {
        let window = self.window.as_ref()?;
        let size = window.inner_size();
        let (tab_h, tool_h, find_h) = self.top_bars(window, size.height);
        let top_off = tab_h + tool_h + find_h;
        let doc_x = self.doc_origin_x(window);
        let doc_w = size.width.saturating_sub(doc_x);
        let pdf_h = size.height.saturating_sub(top_off);
        if pdf_h == 0 || doc_w == 0 {
            return None;
        }
        if !clamp_outside && (my < top_off as f64 || my >= size.height as f64 || mx < doc_x as f64 || mx >= size.width as f64) {
            return None;
        }
        let layout = self.layout.as_ref()?;
        let tab = self.tabs.active_tab()?;
        let doc_win_y = layout::doc_window_y(pdf_h, layout.total_height, tab.scroll_y);
        let raw_doc_y = (my - top_off as f64) - doc_win_y as f64;
        let doc_y = if clamp_outside { raw_doc_y.clamp(0.0, layout.total_height as f64) } else { raw_doc_y };
        let pbox = layout::page_at_point(layout, doc_x, doc_w, tab.scroll_x, mx, doc_y, clamp_outside)?;
        let page_win_x = doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, pbox.left, tab.scroll_x);
        let &(bw, bh) = tab.page_sizes.get(pbox.page_index)?;
        let scale = render_scale(tab.zoom_percent, window);
        let local_x = (mx - page_win_x as f64).clamp(0.0, pbox.width as f64);
        let local_y = (doc_y - pbox.top as f64).clamp(0.0, pbox.height as f64);
        let (px, py) = selection::screen_to_page_points(bw, bh, local_x, local_y, tab.rotation, scale);
        Some((pbox.page_index, px, py))
    }

    fn hit_test_doc(&mut self, mx: f64, my: f64, clamp_outside: bool) -> Option<(TextPos, bool)> {
        if !self.tabs.active_tab()?.supports_text {
            return None;
        }
        let (page, px, py) = self.screen_to_page(mx, my, clamp_outside)?;
        let pt = self.ensure_page_text(page)?;
        let hit = selection::hit_test_page(pt, px, py)?;
        Some((TextPos { page, char_idx: hit.char_idx }, hit.over_text))
    }

    fn hit_test_annot(&self, mx: f64, my: f64) -> Option<u64> {
        let (page, px, py) = self.screen_to_page(mx, my, false)?;
        let window = self.window.as_ref()?;
        let tab = self.tabs.active_tab()?;
        let scale = render_scale(tab.zoom_percent, window);
        annot::hit_test_editable(tab.annots.items(), page, px, py, scale, self.edit_saved_marks)
    }

    fn handle_findbar_press(&mut self, fl: &findbar::FindBarLayout, hit: FindBarHit, scale: f64) -> bool {
        let cx = self.cursor_pos.0;
        match hit {
            FindBarHit::Input => {
                self.page_box.cancel();
                if let Some(find) = self.tabs.active_tab_mut().and_then(|t| t.find.as_mut()) {
                    find.input.click(cx, fl.input, scale, self.text.as_mut());
                    self.request_redraw();
                }
                true
            }
            FindBarHit::Prev => {
                self.blur_find_input();
                self.step_find(false);
                true
            }
            FindBarHit::Next => {
                self.blur_find_input();
                self.step_find(true);
                true
            }
            FindBarHit::CaseToggle => {
                self.blur_find_input();
                if let Some(find) = self.tabs.active_tab_mut().and_then(|t| t.find.as_mut()) {
                    find.case_sensitive = !find.case_sensitive;
                }
                self.start_find_search();
                true
            }
            FindBarHit::Close => {
                self.close_find_bar();
                true
            }
            FindBarHit::Background => {
                if self.blur_find_input() {
                    self.request_redraw();
                }
                true
            }
            FindBarHit::None => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_open_menu_click(
        &mut self,
        event_loop: &ActiveEventLoop,
        button: MouseButton,
        cx: f64,
        cy: f64,
        tab_h: u32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        tool_h: u32,
    ) {
        self.eat_release = true;
        if button == MouseButton::Left {
            match self.popup_menu.on_left_press(cx, cy, win_w, win_h, scale, self.text.as_mut()) {
                MenuClickResult::Action(action) => {
                    self.apply_menu_action(event_loop, action);
                    self.request_redraw();
                    return;
                }
                MenuClickResult::HitPanel => {
                    self.request_redraw();
                    return;
                }
                MenuClickResult::Outside => {}
            }
        }

        let current = self.popup_menu.anchor();
        if button == MouseButton::Left && self.show_toolbar {
            let tl = toolbar::compute_layout(tab_h, win_w, scale);
            match toolbar::hit_test(&tl, cx, cy) {
                ToolbarHit::Menu if current != Some(MenuAnchor::Hamburger) => {
                    self.open_menu_at(MenuAnchor::Hamburger, tl.menu_btn.x as i32, (tl.menu_btn.y + tl.menu_btn.h) as i32);
                    return;
                }
                ToolbarHit::ZoomMenu if !self.tabs.is_empty() && current != Some(MenuAnchor::ZoomButton) => {
                    self.open_menu_at(MenuAnchor::ZoomButton, tl.zoom_btn.x as i32, (tl.zoom_btn.y + tl.zoom_btn.h) as i32);
                    return;
                }
                ToolbarHit::MarkerDrop if !self.tabs.is_empty() => {
                    self.popup_menu.close();
                    self.open_panel_below(PanelKind::Marker, tl.marker_btn, scale);
                    return;
                }
                ToolbarHit::PenDrop if !self.tabs.is_empty() => {
                    self.popup_menu.close();
                    self.open_panel_below(PanelKind::Pen, tl.pen_btn, scale);
                    return;
                }
                _ => {}
            }
        } else if button == MouseButton::Right && cy >= (tab_h + tool_h) as f64 && current != Some(MenuAnchor::Context) {
            self.open_context_menu_at(cx, cy);
            return;
        }

        self.popup_menu.close();
        self.recolor_target = None;
        self.request_redraw();
    }

    fn handle_menu_key(&mut self, event_loop: &ActiveEventLoop, event: &KeyEvent) {
        let Some(window) = &self.window else { return };
        let size = window.inner_size();
        let scale = effective_scale(window);

        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.popup_menu.close();
                self.recolor_target = None;
                self.request_redraw();
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.popup_menu.move_selection(-1);
                self.request_redraw();
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.popup_menu.move_selection(1);
                self.request_redraw();
            }
            Key::Named(NamedKey::ArrowRight) => {
                if self.popup_menu.open_selected_submenu(size.width, size.height, scale, self.text.as_mut()) {
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if self.popup_menu.close_inner_submenu() {
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::Enter) => {
                match self.popup_menu.activate_selected(size.width, size.height, scale, self.text.as_mut()) {
                    MenuKeyResult::Action(action) => {
                        self.apply_menu_action(event_loop, action);
                        self.request_redraw();
                    }
                    MenuKeyResult::Closed | MenuKeyResult::Handled => self.request_redraw(),
                }
            }
            _ => {
                self.popup_menu.close();
                self.request_redraw();
            }
        }
    }

    fn handle_toolbar_press(&mut self, tl: &toolbar::ToolbarLayout, hit: ToolbarHit) -> bool {
        self.blur_find_input();
        let info = self.toolbar_info();
        match hit {
            ToolbarHit::Menu => {
                self.page_box.cancel();
                self.open_via_dialog();
                true
            }
            ToolbarHit::ZoomMenu => {
                self.page_box.cancel();
                if info.has_doc {
                    self.open_menu_at(MenuAnchor::ZoomButton, tl.zoom_btn.x as i32, (tl.zoom_btn.y + tl.zoom_btn.h) as i32);
                    self.eat_release = true;
                }
                true
            }
            ToolbarHit::Marker => {
                self.page_box.cancel();
                if info.has_doc && info.can_annotate {
                    if self.tabs.active_tab().is_some_and(|t| t.selection.is_some()) {
                        self.create_annotation(self.marker_tool);
                        self.eat_release = true;
                    } else {
                        self.toggle_marker_mode();
                    }
                }
                true
            }
            ToolbarHit::MarkerDrop => {
                self.page_box.cancel();
                if info.has_doc && info.can_annotate {
                    let scale = self.window.as_ref().map_or(1.0, |w| effective_scale(w));
                    self.open_panel_below(PanelKind::Marker, tl.marker_btn, scale);
                    self.eat_release = true;
                }
                true
            }
            ToolbarHit::Pen => {
                self.page_box.cancel();
                if info.has_doc && info.can_annotate {
                    self.toggle_pen_mode();
                }
                true
            }
            ToolbarHit::PenDrop => {
                self.page_box.cancel();
                if info.has_doc && info.can_annotate {
                    let scale = self.window.as_ref().map_or(1.0, |w| effective_scale(w));
                    self.open_panel_below(PanelKind::Pen, tl.pen_btn, scale);
                    self.eat_release = true;
                }
                true
            }
            ToolbarHit::PageBox => {
                if info.has_doc {
                    self.page_box.focus(info.page_1based);
                    self.request_redraw();
                }
                true
            }
            ToolbarHit::PrevPage => {
                self.page_box.cancel();
                if info.can_prev { self.jump_page(-1); } else { self.request_redraw(); }
                true
            }
            ToolbarHit::NextPage => {
                self.page_box.cancel();
                if info.can_next { self.jump_page(1); } else { self.request_redraw(); }
                true
            }
            ToolbarHit::Find => {
                self.page_box.cancel();
                if info.has_doc && info.can_text {
                    self.toggle_find_bar();
                }
                true
            }
            ToolbarHit::WebSearch => {
                self.page_box.cancel();
                if info.has_doc && info.can_text {
                    self.search_in_browser();
                }
                true
            }
            ToolbarHit::RotateLeft => {
                self.page_box.cancel();
                if info.has_doc {
                    self.rotate_by(-90);
                }
                true
            }
            ToolbarHit::Rotate => {
                self.page_box.cancel();
                if info.has_doc {
                    let deg = if self.modifiers.shift_key() { -90 } else { 90 };
                    self.rotate_by(deg);
                }
                true
            }
            ToolbarHit::Print => {
                self.page_box.cancel();
                if info.has_doc {
                    self.start_print();
                }
                true
            }
            ToolbarHit::Overflow => {
                self.page_box.cancel();
                if let Some(ov) = tl.overflow_btn {
                    let toggle_off = self.popup_menu.is_open() && self.popup_menu.anchor() == Some(MenuAnchor::ToolbarOverflow);
                    if toggle_off {
                        self.popup_menu.close();
                        self.request_redraw();
                    } else {
                        self.open_menu_at(MenuAnchor::ToolbarOverflow, ov.x as i32, (ov.y + ov.h) as i32);
                    }
                    self.eat_release = true;
                }
                true
            }
            ToolbarHit::Background | ToolbarHit::None => false,
        }
    }

    fn open_overflow_tool_panel(&mut self, kind: PanelKind) {
        let Some(w) = &self.window else { return };
        let size = w.inner_size();
        let scale = effective_scale(w);
        let (tab_h, _, _) = self.top_bars(w, size.height);
        let tl = toolbar::compute_layout(tab_h, size.width, scale);
        let anchor = tl.overflow_btn.unwrap_or(tl.menu_btn);
        self.open_panel_below(kind, anchor, scale);
    }

    fn open_panel_below(&mut self, kind: PanelKind, btn: RectPx, scale: f64) {
        self.popup_menu.close();
        self.clear_bar_hovers();
        self.tooltip = None;
        let gap = (4.0 * scale).round().max(2.0) as i32;
        self.tool_panel.open_at(kind, btn.x as i32, (btn.y + btn.h) as i32 + gap);
        self.request_redraw();
    }

    fn open_menu_at(&mut self, anchor: MenuAnchor, x: i32, y: i32) {
        self.tool_panel.close();
        self.clear_bar_hovers();
        self.tooltip = None;
        if anchor == MenuAnchor::Hamburger {
            self.recent_cache = recent::load_recent();
        }
        let Some(window) = &self.window else { return };
        let size = window.inner_size();
        let scale = effective_scale(window);
        let state = self.menu_state_for(anchor);
        match anchor {
            MenuAnchor::Hamburger | MenuAnchor::Context => {
                self.popup_menu.open_main(anchor, x, y, size.width, size.height, scale, &state, &self.key_bindings, self.text.as_mut());
            }
            MenuAnchor::ZoomButton => {
                self.popup_menu.open_zoom(x, y, size.width, size.height, scale, &state, self.text.as_mut());
            }
            MenuAnchor::ToolbarOverflow => {
                let (tab_h, _, _) = self.top_bars(window, size.height);
                let tl = toolbar::compute_layout(tab_h, size.width, scale);
                let info = self.toolbar_info();
                self.popup_menu.open_toolbar_overflow(
                    x, y, size.width, size.height, scale, &tl.overflow_groups, &state, info.can_prev, info.can_next, &self.key_bindings, self.text.as_mut(),
                );
            }
            MenuAnchor::ColorPicker => {
                let active = self.recolor_target
                    .and_then(|id| {
                        self.note_editor.as_ref().filter(|e| e.annot_id == id).map(|e| e.color)
                            .or_else(|| self.tabs.active_tab()?.annots.get(id).map(|a| a.color))
                    })
                    .unwrap_or_else(|| self.tool_colors.color_of(self.marker_tool));
                self.popup_menu.open_color_picker(x, y, size.width, size.height, scale, active, self.text.as_mut());
            }
            MenuAnchor::SidebarBookmark | MenuAnchor::SidebarFavourite => {
                self.popup_menu.open_sidebar_context(anchor, x, y, size.width, size.height, scale, &self.key_bindings, self.text.as_mut());
            }
        }
        self.zoom_wheel_accum = 0.0;
        self.request_redraw();
    }

    fn request_redraw(&self) {
        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }

    fn apply_menu_action(&mut self, event_loop: &ActiveEventLoop, action: MenuAction) {
        match action {
            MenuAction::Open => self.open_via_dialog(),
            MenuAction::Reload => self.reload_active_tab(),
            MenuAction::OpenRecent(idx) => self.open_recent_index(idx),
            MenuAction::ClearRecent => self.clear_recent_list(),
            MenuAction::Save => { let _ = self.save_active_tab(false); }
            MenuAction::SaveAs => { let _ = self.save_active_tab(true); }
            MenuAction::ExtractPages => self.open_extract_panel(),
            MenuAction::Print => self.start_print(),
            MenuAction::CloseTab => self.close_tab(self.tabs.active_index()),
            MenuAction::Exit => self.request_exit(event_loop),
            MenuAction::ZoomPercent(z) => self.set_zoom(z),
            MenuAction::FitWidth => self.fit_zoom(false),
            MenuAction::FitPage => self.fit_zoom(true),
            MenuAction::PrevPage => self.jump_page(-1),
            MenuAction::NextPage => self.jump_page(1),
            MenuAction::FocusPageBox => self.focus_page_box(),
            MenuAction::RotateLeft => self.rotate_by(-90),
            MenuAction::RotateRight => self.rotate_by(90),
            MenuAction::ToggleContinuous => {
                if !self.tabs.is_empty() {
                    self.toggle_view_mode();
                }
            }
            MenuAction::ToggleBookView => {
                if !self.tabs.is_empty() {
                    self.toggle_book_view();
                }
            }
            MenuAction::ToggleCoverAlone => {
                if !self.tabs.is_empty() {
                    self.toggle_cover_alone();
                }
            }
            MenuAction::ToggleToolbar => self.toggle_toolbar(),
            MenuAction::ShowShortcuts => self.open_shortcuts_panel(),
            MenuAction::ShowSettings => self.open_settings_panel(),
            MenuAction::ToggleSidebar => self.toggle_sidebar(),
            MenuAction::ShowSidebarItems => self.show_sidebar_items(),
            MenuAction::ShowAllFavourites => self.show_sidebar_tab(SidebarTab::Favourites),
            MenuAction::ContextBookmark => {
                if let Some((page, py)) = self.context_page_target.take() {
                    self.toggle_bookmark_at(page, py);
                }
            }
            MenuAction::ContextFavourite => {
                if let Some((page, py)) = self.context_page_target.take() {
                    self.toggle_favourite_at(page, py);
                }
            }
            MenuAction::ToggleBookmark => self.toggle_current_bookmark(),
            MenuAction::ToggleFavourite => self.toggle_current_favourite(),
            MenuAction::RenameSidebarItem => self.start_sidebar_rename(),
            MenuAction::DeleteSidebarItem => self.delete_selected_sidebar_item(),
            MenuAction::Find => self.toggle_find_bar(),
            MenuAction::FindNext => self.step_find(true),
            MenuAction::FindPrev => self.step_find(false),
            MenuAction::Copy => self.copy_selection(),
            MenuAction::SearchInBrowser => self.search_in_browser(),
            MenuAction::HighlightSelection(col) => self.highlight_selection_with_color(col),
            MenuAction::HighlightSelectionCustom => {
                let initial = self.tool_colors.color_of(AnnotKind::Highlight);
                if let Some(window) = self.window.as_ref().cloned() {
                    if let Some(color) = menu::choose_color_dialog(&window, initial) {
                        self.highlight_selection_with_color(color);
                    }
                }
            }
            MenuAction::ExportAnnotations => self.export_annotations_summary(),
            MenuAction::ToggleMarker => self.toggle_marker_mode(),
            MenuAction::OpenMarkerPanel => self.open_overflow_tool_panel(PanelKind::Marker),
            MenuAction::TogglePen => self.toggle_pen_mode(),
            MenuAction::OpenPenPanel => self.open_overflow_tool_panel(PanelKind::Pen),
            MenuAction::ToggleEditSavedMarks => self.toggle_edit_saved_marks(),
            MenuAction::ToggleThumbnailGrid => self.toggle_thumbnail_grid(),
            MenuAction::ToggleLightUi => {
                let next = !tabbar::is_light_ui();
                tabbar::set_light_ui(next);
                self.request_redraw();
            }
            MenuAction::SetUiTheme(light) => {
                tabbar::set_light_ui(light);
                self.request_redraw();
            }
            MenuAction::SetPageTheme(mode) => {
                self.prefs.reading_mode = mode;
                let _ = lastpos::save_prefs(&self.prefs);
                self.request_redraw();
            }
            MenuAction::OpenManual => {
                let manual_path = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("OharaPDF-User-Guide.pdf")));
                if let Some(path) = manual_path {
                    if path.exists() {
                        self.open_path_opts(&path, false, false);
                    } else {
                        self.error_modal = Some("OharaPDF-User-Guide.pdf was not found next to OharaPDF.exe.".to_string());
                        self.error_modal_hover = false;
                        self.request_redraw();
                    }
                }
            }
            MenuAction::ToggleSplitView => self.toggle_split_view(),
            MenuAction::SplitOpenFile => self.open_file_in_split_view(),
            MenuAction::CloseSplitView => {
                if self.split_view.take().is_some() {
                    self.request_redraw();
                }
            }
            MenuAction::AddNote => {
                if let Some((p, px, py)) = self.context_note_target.take() {
                    self.add_note_at(p, (px, py));
                } else {
                    self.add_note_from_action();
                }
            }
            MenuAction::AnnotColor(col) => self.apply_chosen_color(col),
            MenuAction::AnnotCustomColor => self.open_custom_color_dialog(),
            MenuAction::ChangeAnnotColor => {
                let (cx, cy) = self.context_pos;
                self.open_menu_at(MenuAnchor::ColorPicker, cx, cy);
            }
            MenuAction::DeleteAnnotation => self.delete_selected_annotation(),
            MenuAction::ToggleWrapLines => self.toggle_wrap_lines(),
            MenuAction::ToggleSerifFont => self.toggle_serif_font(),
            MenuAction::TextSizeSmaller => self.step_text_size(false),
            MenuAction::TextSizeLarger => self.step_text_size(true),
            MenuAction::TextSizeReset => self.reset_text_size(),
            MenuAction::TextSizePt(pt) => self.set_text_size(pt as f32),
        }
    }

    fn toggle_wrap_lines(&mut self) {
        let Some(mut st) = self.tabs.active_tab().and_then(|t| t.text_settings) else { return };
        st.wrap_lines = !st.wrap_lines;
        self.apply_flowing_settings(st);
    }

    fn toggle_serif_font(&mut self) {
        let Some(mut st) = self.tabs.active_tab().and_then(|t| t.text_settings) else { return };
        st.serif = !st.serif;
        self.apply_flowing_settings(st);
    }

    fn step_text_size(&mut self, larger: bool) {
        let Some(mut st) = self.tabs.active_tab().and_then(|t| t.text_settings) else { return };
        let next = st.next_size_step(larger);
        if (next - st.font_size_pt).abs() > 0.05 {
            st.font_size_pt = next;
            self.apply_flowing_settings(st);
        }
    }

    fn reset_text_size(&mut self) {
        let Some(mut st) = self.tabs.active_tab().and_then(|t| t.text_settings) else { return };
        let def = st.default_size();
        if (def - st.font_size_pt).abs() > 0.05 {
            st.font_size_pt = def;
            self.apply_flowing_settings(st);
        }
    }

    fn set_text_size(&mut self, pt: f32) {
        let Some(mut st) = self.tabs.active_tab().and_then(|t| t.text_settings) else { return };
        if (pt - st.font_size_pt).abs() > 0.05 {
            st.font_size_pt = pt;
            self.apply_flowing_settings(st);
        }
    }

    fn apply_flowing_settings(&mut self, new_settings: TextViewSettings) {
        let (cur_page, cur_off_pt) = self.current_page_offset_pt();
        let ((pos_ch, pos_off), repag_res) = {
            let Some(tab) = self.tabs.active_tab() else { return };
            let Some(doc) = tab.document.as_deref() else { return };
            let pos = crash::guard_call(|| {
                doc.page_pos_at(cur_page, cur_off_pt)
                    .or_else(|| doc.page_start_char(cur_page).map(|o| (0, o)))
                    .unwrap_or((0, 0))
            });
            let pos = match pos {
                Ok(p) => p,
                Err(err) => {
                    self.fail_active_tab(err);
                    return;
                }
            };
            let repag = match crash::guard_call(|| doc.repaginate_doc(new_settings)) {
                Ok(r) => r,
                Err(err) => {
                    self.fail_active_tab(err);
                    return;
                }
            };
            (pos, repag)
        };
        let new_doc = match repag_res {
            Ok(Some(d)) => d,
            Ok(None) => return,
            Err(err) => {
                self.last_error = Some(err);
                self.update_title();
                self.request_redraw();
                return;
            }
        };
        let count = new_doc.page_count().max(1);
        let new_sizes: Vec<(f32, f32)> = (0..count).map(|p| new_doc.page_size(p, 0)).collect();
        let target_pos = new_doc.page_for_pos(pos_ch, pos_off).unwrap_or((0, 0.0));
        if let Some(tab) = self.tabs.active_tab_mut() {
            bookmarks::remap_bookmarks_for_doc(&mut tab.bookmarks, new_doc.as_ref());
            bookmarks::remap_favourites_for_doc(&mut self.sidebar.favourites, &tab.path, new_doc.as_ref());
            tab.text_settings = Some(new_settings);
            tab.page_sizes = new_sizes;
            tab.selection = None;
            if let Some(mut f) = tab.find.take() {
                f.cancel_search();
            }
            tab.document = Some(new_doc);
        }
        self.cached_regions.clear();
        self.page_texts.clear();
        self.sidebar.outline_loaded = false;
        self.ensure_sidebar_tab_data();
        self.rebuild_layout();
        self.jump_to_page_offset(target_pos.0, target_pos.1);
    }

    fn apply_chosen_color(&mut self, color: Color) {
        let allow_saved = self.edit_saved_marks;
        if let Some(id) = self.recolor_target.take() {
            if let Some(mut ed) = self.note_editor.take() {
                if ed.annot_id == id && !ed.area.read_only {
                    if ed.color_target == note_editor::ColorTarget::Text {
                        ed.text_color = color;
                    } else {
                        ed.color = color;
                        ed.no_fill = false;
                        self.tool_colors.set_color_of(ed.kind, color);
                    }
                    self.sync_note_editor_live(&ed);
                    self.note_editor = Some(ed);
                    self.request_redraw();
                    return;
                }
                self.note_editor = Some(ed);
            }
            if let Some(tab) = self.tabs.active_tab_mut() {
                if tab.annots.recolor_editable(id, color, allow_saved) {
                    self.tool_colors.record_recent(color);
                    self.update_title();
                }
            }
        } else {
            self.tool_colors.set_color_of(self.marker_tool, color);
        }
        self.request_redraw();
    }

    fn open_custom_color_dialog(&mut self) {
        let initial = self.recolor_target
            .and_then(|id| self.tabs.active_tab()?.annots.get(id).map(|a| a.color))
            .unwrap_or_else(|| self.tool_colors.color_of(self.marker_tool));
        let Some(window) = self.window.as_ref().cloned() else { return };
        if let Some(color) = menu::choose_color_dialog(&window, initial) {
            self.apply_chosen_color(color);
        } else {
            self.recolor_target = None;
        }
    }

    fn menu_state_for(&self, anchor: MenuAnchor) -> MenuState {
        let need_favs = matches!(anchor, MenuAnchor::Hamburger | MenuAnchor::Context);
        let favs_cache = if !need_favs || (self.sidebar.open && self.sidebar.active_tab == SidebarTab::Favourites) {
            None
        } else {
            Some(bookmarks::load_favourites())
        };
        let favs: &[bookmarks::Favourite] = if need_favs {
            favs_cache.as_deref().unwrap_or(&self.sidebar.favourites)
        } else {
            &[]
        };
        let recent_files = if anchor == MenuAnchor::Hamburger {
            self.recent_cache.clone()
        } else {
            Vec::new()
        };
        match self.tabs.active_tab() {
            Some(tab) => {
                let is_bookmarked = tab.bookmarks.iter().any(|b| b.page == tab.page);
                let is_favourite = favs.iter().any(|f| bookmarks::paths_equal(&f.path, &tab.path) && f.page == tab.page);
                let ctx_page = self.context_page_target.map(|(p, _)| p);
                let context_page_bookmarked = ctx_page.is_some_and(|p| tab.bookmarks.iter().any(|b| b.page == p));
                let context_page_favourite = ctx_page.is_some_and(|p| favs.iter().any(|f| bookmarks::paths_equal(&f.path, &tab.path) && f.page == p));
                let has_items = tab.has_sidebar_items();
                MenuState {
                    has_doc: true,
                    supports_text: tab.supports_text,
                    supports_annotations: tab.supports_annotations,
                    is_dirty: tab.annots.is_dirty() || self.forms.is_dirty(),
                    zoom_percent: tab.zoom_percent,
                    continuous: tab.continuous,
                    book_view: tab.book_view,
                    cover_alone: tab.cover_alone,
                    show_toolbar: self.show_toolbar,
                    sidebar_open: self.sidebar.open,
                    can_toggle_sidebar: has_items || self.sidebar.open,
                    can_show_sidebar_items: has_items,
                    is_bookmarked,
                    is_favourite,
                    context_has_page: ctx_page.is_some(),
                    context_page_bookmarked,
                    context_page_favourite,
                    find_open: tab.find.is_some(),
                    has_selection: tab.selection.is_some(),
                    over_annot: self.recolor_target.is_some(),
                    over_annot_has_text: self.recolor_target.is_some_and(|id| self.annot_has_text_quads(id)),
                    thumb_grid_open: self.thumb_grid.is_some(),
                    split_view_open: self.split_view.is_some(),
                    split_same_file: self.split_view.as_ref().is_none_or(|sv| sv.is_same_file()),
                    marker_mode: self.marker_mode,
                    pen_mode: self.pen_mode,
                    edit_saved_marks: self.edit_saved_marks,
                    is_flowing: tab.text_settings.is_some(),
                    is_monospace: tab.text_settings.is_some_and(|s| s.monospace),
                    wrap_lines: tab.text_settings.is_some_and(|s| s.wrap_lines),
                    serif_font: tab.text_settings.is_some_and(|s| s.serif),
                    text_size_pt: tab.text_settings.map_or(10, |s| s.font_size_pt.round() as u32),
                    reading_mode: self.prefs.reading_mode,
                    recent_files,
                }
            }
            None => MenuState {
                has_doc: false,
                supports_text: false,
                supports_annotations: false,
                is_dirty: false,
                zoom_percent: 100,
                continuous: true,
                book_view: false,
                cover_alone: true,
                show_toolbar: self.show_toolbar,
                sidebar_open: self.sidebar.open,
                can_toggle_sidebar: self.sidebar.open,
                can_show_sidebar_items: false,
                is_bookmarked: false,
                is_favourite: false,
                context_has_page: false,
                context_page_bookmarked: false,
                context_page_favourite: false,
                find_open: false,
                has_selection: false,
                over_annot: false,
                over_annot_has_text: false,
                thumb_grid_open: false,
                split_view_open: false,
                split_same_file: true,
                marker_mode: false,
                pen_mode: false,
                edit_saved_marks: self.edit_saved_marks,
                is_flowing: false,
                is_monospace: false,
                wrap_lines: true,
                serif_font: false,
                text_size_pt: 10,
                reading_mode: self.prefs.reading_mode,
                recent_files,
            },
        }
    }

    fn toolbar_info(&self) -> ToolbarInfo {
        let marker_color = self.tool_colors.color_of(self.marker_tool);
        let pen_color = self.tool_colors.color_of(AnnotKind::Ink);
        let overflow_active = self.popup_menu.is_open() && self.popup_menu.anchor() == Some(MenuAnchor::ToolbarOverflow);
        let Some(tab) = self.tabs.active_tab() else {
            return ToolbarInfo {
                has_doc: false,
                can_text: false,
                find_open: false,
                page_1based: 0,
                page_right_1based: None,
                total_pages: 0,
                zoom_percent: 100,
                can_prev: false,
                can_next: false,
                can_annotate: false,
                marker_mode: false,
                marker_tool: self.marker_tool,
                marker_color,
                pen_mode: false,
                pen_color,
                overflow_active,
                hover: self.toolbar_hover,
            };
        };
        let total = tab.page_sizes.len();
        let active_row = self.layout.as_ref().and_then(|l| l.row_containing_page(tab.page));
        let (page_1based, page_right_1based) = if tab.book_view {
            active_row.map_or((tab.page + 1, None), |r| r.toolbar_pair_1based())
        } else {
            (tab.page + 1, None)
        };
        let rightmost = page_right_1based.unwrap_or(page_1based);
        let (can_prev, can_next) = (page_1based > 1, rightmost < total);
        ToolbarInfo {
            has_doc: true,
            can_text: tab.supports_text,
            find_open: tab.find.is_some(),
            page_1based,
            page_right_1based,
            total_pages: total,
            zoom_percent: tab.zoom_percent,
            can_prev,
            can_next,
            can_annotate: tab.supports_annotations,
            marker_mode: self.marker_mode,
            marker_tool: self.marker_tool,
            marker_color,
            pen_mode: self.pen_mode,
            pen_color,
            overflow_active,
            hover: self.toolbar_hover,
        }
    }

    fn ensure_regions_for(&mut self, win_w: u32, pdf_h: u32, ui_scale: f64) {
        if self.last_error.is_some() || pdf_h == 0 {
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let scale = {
            let Some(tab) = self.tabs.active_tab() else { return };
            render_scale_for(tab.zoom_percent, ui_scale)
        };
        let (rotation, scroll_x, win_y0, win_y1, need_y0, need_y1, visible) = {
            let Some(tab) = self.tabs.active_tab() else { return };
            let (win_y0, win_y1) = visible_doc_span(pdf_h, layout.total_height, tab.scroll_y);
            let visible: Vec<PageBox> = layout
                .visible_pages(win_y0, win_y1)
                .iter()
                .copied()
                .filter(|p| {
                    let px = layout::doc_item_window_x(win_w, layout.max_width, p.left, tab.scroll_x);
                    px < win_w as i64 && px + p.width as i64 > 0
                })
                .collect();
            (tab.rotation, tab.scroll_x, win_y0, win_y1, win_y0, win_y1, visible)
        };
        let max_width = layout.max_width;
        self.cached_regions
            .retain(|r| visible.iter().any(|p| p.page_index == r.page_index));
        self.page_previews
            .retain(|r| visible.iter().any(|p| p.page_index == r.page_index));

        let Some(tab) = self.tabs.active_tab_mut() else { return };
        if tab.failed_reason.is_some() {
            return;
        }
        let Some(doc) = tab.document.as_deref() else { return };
        let load_forms = tab.supports_annotations && doc.clone_pdf_backing().is_some();
        for p in visible {
            if tab.annots.needs_page_load(p.page_index) {
                let items = match crash::guard_call(|| doc.page_markups(p.page_index)) {
                    Ok(v) => v,
                    Err(err) => {
                        self.fail_active_tab(err);
                        return;
                    }
                };
                tab.annots.insert_loaded_for_page(p.page_index, items);
            }
            if load_forms && self.forms.needs_page_load(p.page_index) {
                let fields = crash::guard_call(|| doc.page_form_fields(p.page_index)).unwrap_or_default();
                self.forms.insert_loaded_for_page(p.page_index, fields);
            }
            let mut skip = tab.annots.skip_refs_for_page(p.page_index);
            if load_forms {
                skip.extend(self.forms.skip_refs_for_page(p.page_index));
            }
            if self.async_render {
                if let Some(backing) = doc.clone_pdf_backing() {
                    let doc_id = tab.id;
                    let page_win_x = layout::doc_item_window_x(win_w, max_width, p.left, scroll_x);
                    let vx0 = (-page_win_x).max(0) as u32;
                    let vx1 = (win_w as i64 - page_win_x).clamp(0, p.width as i64) as u32;
                    let vw = vx1.saturating_sub(vx0);
                    let p_bot = p.top.saturating_add(p.height as i64);
                    let vis_y0 = (win_y0.max(p.top) - p.top) as u32;
                    let vis_y1 = (win_y1.min(p_bot).saturating_sub(p.top)) as u32;
                    if vw > 0 && vis_y0 < vis_y1 {
                        let check_h = vis_y1 - vis_y0;
                        let covered = self.cached_regions.iter().any(|r| {
                            r.page_index == p.page_index && r.covers(vx0, vis_y0, vw, check_h, scale, rotation)
                        });
                        if !covered {
                            // Flat-memory viewport cap: bound sharp region strictly to viewport (+32 px vertical),
                            // so RAM stays flat across 98% -> 186% -> 400% -> 900% zoom just like SumatraPDF.
                            let margin_y = 32i64;
                            let reg_y0 = (win_y0.saturating_sub(margin_y).max(p.top) - p.top) as u32;
                            let reg_y1 = (win_y1.saturating_add(margin_y).min(p_bot).saturating_sub(p.top)) as u32;
                            let reg_h = reg_y1.saturating_sub(reg_y0).max(1);
                            let region = render_worker::RegionPx { x: vx0, y: reg_y0, w: vw, h: reg_h };
                            let need_submit = !self
                                .pending_sharp_pages
                                .get(&p.page_index)
                                .is_some_and(|&(g, pr)| g == self.render_generation && pr.covers(vx0, vis_y0, vw, check_h));
                            if need_submit {
                                if let Ok(mut docs) = self.render_docs.lock() {
                                    docs.entry(doc_id).or_insert(backing);
                                }
                                let job_id = self.next_render_job_id;
                                self.next_render_job_id += 1;
                                self.pending_sharp_pages.insert(p.page_index, (self.render_generation, region));
                                self.render_queue.submit(render_worker::RenderJob {
                                    job_id,
                                    doc_id,
                                    generation: self.render_generation,
                                    page: p.page_index,
                                    scale,
                                    rotation,
                                    region,
                                    skip_annotations: skip,
                                    is_thumb: false,
                                });
                            }
                        }
                    }
                    continue;
                }
            }
            let render_call = crash::guard_call(|| {
                ensure_page_region(
                    &mut self.cached_regions,
                    doc,
                    scale,
                    rotation,
                    win_w,
                    pdf_h,
                    scroll_x,
                    max_width,
                    win_y0,
                    win_y1,
                    need_y0,
                    need_y1,
                    p,
                    &skip,
                )
            });
            match render_call {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    self.last_error = Some(err);
                    self.update_title();
                    break;
                }
                Err(panic_err) => {
                    self.fail_active_tab(panic_err);
                    return;
                }
            }
        }
        self.retain_needed_page_texts();
    }

    #[cfg(feature = "memstats")]
    fn dump_memstats(&self, tag: &str) {
        let reg_bytes: usize = self.cached_regions.iter().map(|r| r.rgb.len()).sum();
        let (win_w, win_h) = self.last_win_size;
        let band_bytes = self.band_buf.capacity() * std::mem::size_of::<u32>();
        let tab_info = self.tabs.active_tab().map_or((0, 0, 0), |t| {
            let resets = t.document.as_deref().map_or(0, |d| d.memstats_renders_since_reset());
            (t.page + 1, t.annots.items().len(), resets)
        });
        let details = format!(
            "win={}x{} band_buf={} regions={} ({}) page_texts={} tabs={} page={} annots={} pdf_renders={}",
            win_w,
            win_h,
            memstats::fmt_mb(band_bytes),
            self.cached_regions.len(),
            memstats::fmt_mb(reg_bytes),
            self.page_texts.len(),
            self.tabs.len(),
            tab_info.0,
            tab_info.1,
            tab_info.2,
        );
        memstats::append_memstats_file(tag, &details);
    }

    #[cfg(feature = "memstats")]
    fn log_memstats_if_enabled(&self) {
        if std::env::var_os("PDF_SPIKE_MEMSTATS").is_none() {
            return;
        }
        self.dump_memstats("draw");
    }

    #[cfg(feature = "memstats")]
    fn run_memstats_suite_once(&mut self, event_loop: &ActiveEventLoop) {
        use std::time::Instant;
        if self.memstats_suite_done || std::env::var_os("PDF_SPIKE_MEMSTATS_SUITE").is_none() {
            return;
        }
        self.memstats_suite_done = true;
        self.draw();
        self.dump_memstats("a_empty");

        let res = self.tabs.open_file(Path::new("Main Final Report.pdf"));
        self.finish_tab_action(res);
        let t0 = Instant::now();
        self.draw();
        let first_draw_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.dump_memstats(&format!("b_report_p1_100 (draw={first_draw_ms:.1}ms)"));

        let t_scroll = Instant::now();
        for _ in 0..20 {
            self.jump_page(1);
            self.draw();
        }
        let scroll20_ms = t_scroll.elapsed().as_secs_f64() * 1000.0;
        self.dump_memstats(&format!("c_after_20p (scroll20={scroll20_ms:.1}ms)"));

        let t_zoom = Instant::now();
        self.set_zoom(150);
        self.draw();
        self.set_zoom(100);
        self.draw();
        let zoom_ms = t_zoom.elapsed().as_secs_f64() * 1000.0;
        self.dump_memstats(&format!("perf_zoom_150_100 ({zoom_ms:.1}ms)"));

        self.toggle_sidebar();
        self.draw();
        self.dump_memstats("d_sidebar_open");

        self.toggle_sidebar();
        self.open_shortcuts_panel();
        self.draw();
        self.dump_memstats("e_panel_open");

        self.shortcuts_panel = None;
        self.draw();
        self.dump_memstats("e_panel_closed");

        let r_sc = self.tabs.open_file(Path::new("scanned.pdf"));
        self.finish_tab_action(r_sc);
        self.draw();
        self.dump_memstats("g_scanned_100");

        let tmp = std::env::temp_dir();
        let mut extras = Vec::new();
        for i in 1..=3 {
            let p = tmp.join(format!("ms_tab_{i}.pdf"));
            let _ = fs::copy("Main Final Report.pdf", &p);
            let r = self.tabs.open_file(&p);
            self.finish_tab_action(r);
            extras.push(p);
        }
        self.switch_tab(0);
        self.draw();
        self.dump_memstats("f_5_tabs");
        for p in extras {
            let _ = fs::remove_file(p);
        }
        while !self.tabs.is_empty() {
            self.close_tab(0);
        }
        self.draw();
        self.dump_memstats("f2_all_tabs_closed");

        let imgs = memstats::create_bench_images(&tmp);
        for (label, path) in &imgs {
            let t_open = Instant::now();
            let r = self.tabs.open_file(path);
            self.finish_tab_action(r);
            let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;
            let t_draw = Instant::now();
            self.draw();
            let draw_ms = t_draw.elapsed().as_secs_f64() * 1000.0;
            self.dump_memstats(&format!("{label}_100 (open={open_ms:.1}ms, draw={draw_ms:.1}ms)"));
            if *label == "pic_jpg_12mp" {
                self.set_zoom(25);
                let tz = Instant::now();
                self.draw();
                let zms = tz.elapsed().as_secs_f64() * 1000.0;
                self.dump_memstats(&format!("{label}_25 (zoom25_draw={zms:.1}ms)"));
            }
            self.close_tab(0);
            self.draw();
            self.dump_memstats(&format!("{label}_closed"));
        }
        for (_, path) in imgs {
            let _ = fs::remove_file(path);
        }
        event_loop.exit();
    }

    #[cfg(feature = "memstats")]
    fn run_memstats_epub_suite(&mut self, event_loop: &ActiveEventLoop) {
        use std::time::Instant;
        if self.memstats_suite_done || std::env::var_os("PDF_SPIKE_MEMSTATS_EPUB").is_none() {
            return;
        }
        self.memstats_suite_done = true;
        let examples = Path::new("examples");
        let out_dir = examples.join("out");
        let _ = fs::create_dir_all(&out_dir);

        let p_e3 = examples.join("generated_epub3.epub");
        let p_e2 = examples.join("generated_epub2.epub");
        write_demo_epub3(&p_e3);
        write_demo_epub2(&p_e2);

        self.draw();
        self.dump_memstats("epub_0_empty");

        let mut targets: Vec<(String, PathBuf, usize)> = vec![
            ("epub3".to_string(), p_e3.clone(), 4),
            ("epub2".to_string(), p_e2.clone(), 3),
        ];
        if let Ok(rd) = fs::read_dir(r"d:\Experiments\epub_tests") {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("epub")) {
                    let tag = p.file_stem().and_then(|s| s.to_str()).unwrap_or("real").to_string();
                    targets.push((tag, p, 3));
                }
            }
        }

        for (tag, path, export_n) in targets {
            let t0 = Instant::now();
            let res = self.tabs.open_file(&path);
            self.finish_tab_action(res);
            let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let pages = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
            self.draw();
            self.dump_memstats(&format!("epub_{tag}_open (open={open_ms:.1}ms, pages={pages})"));

            if let Some(doc) = self.tabs.active_tab().and_then(|t| t.document.as_deref()) {
                let zoom = 150.0 / 72.0;
                for pg in 0..pages.min(export_n) {
                    if let Ok(bmp) = doc.render_page(pg, zoom, 0) {
                        let out_png = out_dir.join(format!("{tag}_p{}.png", pg + 1));
                        let _ = image::save_buffer_with_format(&out_png, &bmp.pixels, bmp.width, bmp.height, image::ColorType::Rgba8, image::ImageFormat::Png);
                    }
                }
                if let Some(factory) = doc.clone_search_doc() {
                    let count = doc.page_count();
                    let found_cnt = std::thread::spawn(move || {
                        let d = factory().unwrap();
                        let mut hits = 0usize;
                        for pg in 0..count {
                            if let Ok(pt) = d.page_text(pg) {
                                hits += search::find_matches(&pt, "Chapter", false).len();
                            }
                        }
                        hits
                    })
                    .join()
                    .unwrap_or(0);
                    eprintln!("EPUB_SEARCH tag={tag} hits={found_cnt}");
                }
            }

            let t_sc = Instant::now();
            for _ in 0..pages.saturating_sub(1) {
                self.jump_page(1);
                self.draw();
            }
            let scroll_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
            self.dump_memstats(&format!("epub_{tag}_scrolled_all (pages={pages}, scroll_ms={scroll_ms:.1}ms)"));

            self.toggle_serif_font();
            self.set_text_size(14.0);
            let pages_14 = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
            self.draw();
            self.dump_memstats(&format!("epub_{tag}_sans14 (pages={pages_14})"));

            self.close_tab(0);
            self.draw();
            self.dump_memstats(&format!("epub_{tag}_closed"));
        }
        event_loop.exit();
    }

    #[cfg(feature = "memstats")]
    fn run_memstats_md_suite(&mut self, event_loop: &ActiveEventLoop) {
        use std::time::Instant;
        if self.memstats_suite_done || std::env::var_os("PDF_SPIKE_MEMSTATS_MD").is_none() {
            return;
        }
        self.memstats_suite_done = true;

        let examples = Path::new("examples");
        let _ = fs::create_dir_all(examples.join("out"));
        let chart_path = examples.join("sample_chart.png");
        if !chart_path.exists() {
            let img: image::ImageBuffer<image::Rgb<u8>, Vec<u8>> = image::ImageBuffer::from_fn(480, 220, |x, y| {
                let grid = x % 40 == 0 || y % 40 == 0;
                if grid {
                    image::Rgb([220, 226, 234])
                } else {
                    let curve = ((x as f32 * 0.04).sin() * 60.0 + 110.0) as i32;
                    if (y as i32 - curve).abs() <= 3 {
                        image::Rgb([9, 105, 218])
                    } else {
                        image::Rgb([248, 250, 252])
                    }
                }
            });
            let _ = img.save(&chart_path);
        }

        let p_show = examples.join("markdown_showcase.md");
        let p_200 = examples.join("markdown_200p.md");
        {
            let mut s = String::from("# Big Markdown Benchmark\n\n");
            for c in 1..=620 {
                s.push_str(&format!(
                    "## Section {c}\n\n\
                     Paragraph {c} with **bold**, *italic*, ~~strike~~, `code_{c}`, and [link](https://example.com/{c}) testing large paginated streaming markdown layout cleanly across two hundred pages.\n\n\
                     - Item {c}.1 with nested detail\n- [x] Item {c}.2 completed\n\n\
                     ```\nfn sec_{c}() {{ println!(\"{c}\"); }}\n```\n\n\
                     | Col A | Col B | Col C |\n| :--- | :---: | ---: |\n| R{c}a | Center | {c}00 |\n| R{c}b | Mid | {c}01 |\n\n"
                ));
            }
            let _ = fs::write(&p_200, s);
        }

        self.draw();
        self.dump_memstats("md_0_empty");

        let t0 = Instant::now();
        let r1 = self.tabs.open_file(&p_show);
        self.finish_tab_action(r1);
        let t_show = t0.elapsed().as_secs_f64() * 1000.0;
        let pages_show = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        self.draw();
        self.dump_memstats(&format!("md_1_showcase_100 (open={t_show:.1}ms, pages={pages_show})"));

        // Export every showcase page as PNG for visual inspection.
        if let Some(doc) = self.tabs.active_tab().and_then(|t| t.document.as_deref()) {
            let zoom = 150.0 / 72.0;
            for pg in 0..doc.page_count() {
                if let Ok(bmp) = doc.render_page(pg, zoom, 0) {
                    let out_png = examples.join("out").join(format!("md_showcase_p{}.png", pg + 1));
                    let _ = image::save_buffer_with_format(
                        &out_png,
                        &bmp.pixels,
                        bmp.width,
                        bmp.height,
                        image::ColorType::Rgba8,
                        image::ImageFormat::Png,
                    );
                }
            }
            let pt0 = doc.page_text(0).unwrap_or_default();
            let find_ok = !search::find_matches(&pt0, "क्षत्रिय", false).is_empty()
                && !search::find_matches(&pt0, "કૃષ્ણ", false).is_empty();
            let ol_roots = doc.outline_children(None, 0).len();
            eprintln!("SHOWCASE_CHECK pages={pages_show} find_ok={find_ok} outline_roots={ol_roots}");
        }

        // Exercise zoom, book view, rotation, text size change on showcase.
        self.apply_flowing_settings(TextViewSettings { font_size_pt: 16.0, ..TextViewSettings::markdown_default() });
        let pages_16 = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        self.toggle_book_view();
        self.draw();
        self.toggle_book_view();
        self.rotate_by(90);
        self.draw();
        self.rotate_by(-90);
        self.dump_memstats(&format!("md_2_showcase_resized_rotated (pages_16pt={pages_16})"));
        self.close_tab(0);

        // Open 200-page Markdown file and scroll through pages.
        let t0 = Instant::now();
        let r2 = self.tabs.open_file(&p_200);
        self.finish_tab_action(r2);
        let t_200 = t0.elapsed().as_secs_f64() * 1000.0;
        let pages_200 = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        self.draw();
        self.dump_memstats(&format!("md_3_200p_100 (open={t_200:.1}ms, pages={pages_200})"));

        let t_sc = Instant::now();
        for _ in 0..pages_200.min(30) {
            self.jump_page(1);
            self.draw();
        }
        let sc_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
        self.dump_memstats(&format!("md_4_200p_scrolled30 (scroll30={sc_ms:.1}ms)"));

        self.close_tab(0);
        self.draw();
        self.dump_memstats("md_5_after_close");
        event_loop.exit();
    }

    #[cfg(feature = "memstats")]
    fn run_memstats_flow_suite(&mut self, event_loop: &ActiveEventLoop) {
        use std::time::Instant;
        if self.memstats_suite_done || std::env::var_os("PDF_SPIKE_MEMSTATS_FLOW").is_none() {
            return;
        }
        self.memstats_suite_done = true;
        let dir = std::env::temp_dir().join(format!("pdf_spike_flow_suite_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        // 1. Create test files
        let p_3p = dir.join("english_3p.txt");
        let eng_line = "The quick brown fox jumps over the lazy dog while testing A4 pagination.\tTab\n";
        let _ = fs::write(&p_3p, eng_line.repeat(75));

        let p_mix = dir.join("mixed_unicode.txt");
        let mix_line = "English text with हिन्दी में क्षत्रिय विद्यालय क्रि त्र द्य र्की; ગુજરાતીમાં જ્ઞાન કૃષ્ણ પ્રેમ વિદ્યા; emoji 📄🔍😊🚀 and a very long unwrapped tail abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789\n";
        let _ = fs::write(&p_mix, mix_line.repeat(30));

        let p_u16 = dir.join("utf16le.txt");
        let mut u16_bytes = vec![0xFFu8, 0xFE];
        for u in "UTF-16 LE line: हिन्दी क्षत्रिय ગુજરાતી કૃષ્ણ 😊\r\nSecond line\r\n".encode_utf16() {
            u16_bytes.extend_from_slice(&u.to_le_bytes());
        }
        let _ = fs::write(&p_u16, &u16_bytes);

        let p_ansi = dir.join("ansi.txt");
        let _ = fs::write(&p_ansi, [b'H', b'e', b'l', b'l', b'o', b' ', 0xE9, b' ', b'A', b'N', b'S', b'I', b'\r', b'\n']);

        let p_300p = dir.join("book_300p.txt");
        let book_line = "Chapter text paragraph line for pagination and smooth scroll verification.\n";
        let _ = fs::write(&p_300p, book_line.repeat(15_000));

        let p_20mb = dir.join("huge_20mb.log");
        let log_line = "2026-12-08 16:00:00.123 INFO  [worker-04] Request completed status=200 latency=4ms path=/api/v1/render\n";
        let reps = (20 * 1024 * 1024) / log_line.len() + 1;
        let _ = fs::write(&p_20mb, log_line.repeat(reps));

        self.draw();
        self.dump_memstats("flow_0_empty");

        // Open 3-page English .txt
        let t0 = Instant::now();
        let r1 = self.tabs.open_file(&p_3p);
        self.finish_tab_action(r1);
        let t_3p = t0.elapsed().as_secs_f64() * 1000.0;
        let pages_3p = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        self.draw();
        self.dump_memstats(&format!("flow_1_3p_100 (open={t_3p:.1}ms, pages={pages_3p})"));
        self.close_tab(0);

        // Open mixed Hindi+Gujarati+Emoji .txt and exercise features
        let t0 = Instant::now();
        let r2 = self.tabs.open_file(&p_mix);
        self.finish_tab_action(r2);
        let t_mix = t0.elapsed().as_secs_f64() * 1000.0;
        let pages_mix = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        self.draw();

        let (copy_ok, find_hi, find_gu, print_ok, wrap_off_w) = {
            let doc = self.tabs.active_tab().and_then(|t| t.document.as_deref()).unwrap();
            let pt0 = doc.page_text(0).unwrap();
            let full0 = pt0.as_string();
            let sel = TextSelection {
                anchor: TextPos { page: 0, char_idx: 0 },
                active: TextPos { page: 0, char_idx: pt0.chars.len().saturating_sub(2) },
            };
            let copied = selection::build_selected_text(&[(0, &pt0)], sel);
            let copy_ok = copied.contains("क्षत्रिय") && copied.contains("કૃષ્ણ") && copied.contains("🚀") && full0.contains("हिन्दी");
            let find_hi = !search::find_matches(&pt0, "क्षत्रिय", false).is_empty();
            let find_gu = !search::find_matches(&pt0, "કૃષ્ણ", false).is_empty();
            // Worker thread print/render check via clone_search_doc
            let factory = doc.clone_search_doc().unwrap();
            let pbmp = std::thread::spawn(move || {
                let d = factory().unwrap();
                d.render_region(0, 300.0 / 72.0, 0, 0, 0, 512, 256, &[]).unwrap()
            })
            .join()
            .unwrap();
            let print_ok = pbmp.width == 512 && pbmp.height == 256;
            (copy_ok, find_hi, find_gu, print_ok, doc.page_size(0, 0).0)
        };
        // Bookmark on page 1 -> resize to 18pt -> verify bookmark offset & reading position
        let bm_ch = self.tabs.active_tab().and_then(|t| t.document.as_deref()?.char_offset_at(1, 0.0)).unwrap();
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.bookmarks.push(bookmarks::Bookmark { page: 1, offset_pt: 0.0, heading: "HindiGuj".into(), chapter: None, char_offset: Some(bm_ch) });
        }
        self.jump_to_page_offset(1, 0.0);
        let pre_bm_page = self.tabs.active_tab().map_or(0, |t| t.bookmarks[0].page);
        self.set_text_size(18.0);
        let bm_after_page = self.tabs.active_tab().and_then(|t| t.bookmarks.first().map(|b| (pre_bm_page, b.page, t.page)));
        self.toggle_wrap_lines();
        let wrap_w = self.tabs.active_tab().map_or(0.0, |t| t.page_sizes[0].0);
        self.toggle_book_view();
        self.draw();
        self.rotate_by(90);
        self.draw();
        self.set_zoom(50);
        self.draw();
        self.set_zoom(400);
        self.draw();
        self.dump_memstats(&format!(
            "flow_2_mixed (open={t_mix:.1}ms, pages={pages_mix}, copy_ok={copy_ok}, find_hi={find_hi}, find_gu={find_gu}, print_ok={print_ok}, bm_page_pair={bm_after_page:?}, wrap_on_w={wrap_off_w:.1}, wrap_off_w={wrap_w:.1})"
        ));
        self.close_tab(0);

        // Open UTF-16 LE BOM & ANSI
        let t0 = Instant::now();
        let r3 = self.tabs.open_file(&p_u16);
        self.finish_tab_action(r3);
        let t_u16 = t0.elapsed().as_secs_f64() * 1000.0;
        let u16_pages = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        let u16_ok = self.tabs.active_tab().and_then(|t| t.document.as_deref()?.page_text(0).ok()).is_some_and(|p| p.as_string().contains("क्षत्रिय"));
        self.dump_memstats(&format!("flow_3_utf16 (open={t_u16:.1}ms, pages={u16_pages}, ok={u16_ok})"));
        self.close_tab(0);

        let t0 = Instant::now();
        let r4 = self.tabs.open_file(&p_ansi);
        self.finish_tab_action(r4);
        let t_ansi = t0.elapsed().as_secs_f64() * 1000.0;
        let ansi_pages = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        let ansi_ok = self.tabs.active_tab().and_then(|t| t.document.as_deref()?.page_text(0).ok()).is_some_and(|p| p.as_string().contains("Hello") && p.as_string().contains("ANSI"));
        self.dump_memstats(&format!("flow_4_ansi (open={t_ansi:.1}ms, pages={ansi_pages}, ok={ansi_ok})"));
        self.close_tab(0);

        // Open 300-page text file and scroll through ALL pages
        let t0 = Instant::now();
        let r5 = self.tabs.open_file(&p_300p);
        self.finish_tab_action(r5);
        let t_300 = t0.elapsed().as_secs_f64() * 1000.0;
        let pages_300 = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        self.draw();
        let t_sc = Instant::now();
        for _ in 0..pages_300 {
            self.jump_page(1);
            self.draw();
        }
        let sc_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
        self.dump_memstats(&format!("flow_5_300p_scrolled (open={t_300:.1}ms, pages={pages_300}, scroll_all={sc_ms:.1}ms)"));
        self.close_tab(0);

        // Open 20 MB .log file
        let t0 = Instant::now();
        let r6 = self.tabs.open_file(&p_20mb);
        self.finish_tab_action(r6);
        let t_20m = t0.elapsed().as_secs_f64() * 1000.0;
        let pages_20m = self.tabs.active_tab().map_or(0, |t| t.page_sizes.len());
        self.draw();
        self.dump_memstats(&format!("flow_6_20mb_log (open={t_20m:.1}ms, pages={pages_20m})"));

        // Close 20 MB log
        self.close_tab(0);
        self.draw();
        self.dump_memstats("flow_7_after_close");

        let _ = fs::remove_dir_all(&dir);
        event_loop.exit();
    }

    fn draw(&mut self) {
        let grew_pages = if let Some(tab) = self.tabs.active_tab_mut() {
            if let Some(doc) = tab.document.as_deref() {
                let live = doc.page_count();
                if live > tab.page_sizes.len() {
                    let old_len = tab.page_sizes.len();
                    tab.page_sizes.reserve(live - old_len);
                    for p in old_len..live {
                        tab.page_sizes.push(doc.page_size(p, 0));
                    }
                    tab.has_outline = doc.has_outline();
                    true
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };
        if grew_pages {
            self.rebuild_layout();
        }
        let Some(window) = self.window.as_ref().cloned() else { return };
        let size = window.inner_size();
        let (Some(win_w), Some(win_h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        let (ww, wh) = (win_w.get(), win_h.get());
        let scale = effective_scale(&window);
        let Some(hwnd) = menu::hwnd_from_window(&window) else { return };
        if self.erase_disabled_hwnd != Some(hwnd as isize) {
            backbuffer::disable_window_erase_bkgnd(hwnd);
            self.erase_disabled_hwnd = Some(hwnd as isize);
        }
        let hdc = unsafe { GetDC(hwnd) };
        if hdc.is_null() {
            return;
        }
        let reuse = self
            .back_buffer
            .as_ref()
            .is_some_and(|bb| backbuffer::should_reuse_backbuffer(bb.w, bb.h, ww, wh));
        if !reuse {
            self.back_buffer = backbuffer::BackBuffer::new(ww, wh);
        }
        if let Some(mut bb) = self.back_buffer.take() {
            self.compose_frame_bands(ww, wh, scale, |y0, bh, band| {
                bb.write_band(y0, ww, bh, band);
            });
            bb.present(hdc, ww, wh);
            bb.last_paint = Instant::now();
            self.back_buffer = Some(bb);
        } else {
            self.compose_frame_bands(ww, wh, scale, |y0, bh, band| {
                blit_band_to_hdc(hdc, y0, ww, bh, band);
            });
        }
        unsafe { ReleaseDC(hwnd, hdc) };
        if !self.first_draw_timed {
            self.first_draw_timed = true;
            if env::var_os("PDF_SPIKE_TIME_FIRST_DRAW").is_some() {
                println!("FIRST_DRAW_MS={:.2}", self.start_instant.elapsed().as_secs_f64() * 1000.0);
            }
        }
        #[cfg(feature = "memstats")]
        self.log_memstats_if_enabled();
    }

    fn compose_frame_bands(
        &mut self,
        ww: u32,
        wh: u32,
        scale: f64,
        mut on_band: impl FnMut(u32, u32, &[u32]),
    ) {
        let (tab_h, tool_h, find_h) = self.top_bars_for(wh, scale);
        let top_off = tab_h + tool_h + find_h;
        let pdf_h = wh.saturating_sub(top_off);
        let doc_x = self.sidebar.width_px(ww, scale);
        let doc_w = ww.saturating_sub(doc_x);
        let split_geom = if self.thumb_grid.is_none() && self.split_view.is_some() {
            Some(split_view::compute_geometry(doc_x, doc_w, scale))
        } else {
            None
        };
        let main_doc_w = split_geom.map_or(doc_w, |g| g.left_w);
        if !self.tabs.is_empty() && self.thumb_grid.is_none() {
            self.ensure_regions_for(main_doc_w, pdf_h, scale);
            if let (Some(sv), Some(g), Some(tab)) = (&mut self.split_view, split_geom, self.tabs.active_tab()) {
                if let Some(doc) = tab.document.as_deref() {
                    let r_scale = render_scale_for(tab.zoom_percent, scale);
                    let skip = tab.annots.skip_refs_for_page(sv.right_page);
                    let content_h = pdf_h.saturating_sub(split_view::right_header_h(scale));
                    let _ = crash::guard_call(|| {
                        sv.ensure_region(doc, tab.page_sizes.len(), r_scale, tab.rotation, g.right_w, content_h, &skip)
                    });
                }
            }
        }
        let side_layout = self.sidebar_layout_for(ww, wh, scale);
        let pdf_scale = self.tabs.active_tab().map_or(1.0, |t| render_scale_for(t.zoom_percent, scale));
        let info = self.toolbar_info();
        let note_anchor = self
            .note_editor
            .as_ref()
            .and_then(|ed| self.note_anchor_rect_for(ed.annot_id, ww, wh, scale));

        let mut side_buf = std::mem::take(&mut self.side_buf);
        let has_sidebar = self.render_sidebar_strip(&mut side_buf, &side_layout, wh);
        let mut overlay_buf = std::mem::take(&mut self.overlay_buf);
        let has_overlay = self.render_overlay_mask(&mut overlay_buf, ww, wh, scale, tab_h, top_off, note_anchor);
        let mut ui_scratch_buf = std::mem::take(&mut self.ui_scratch_buf);
        let band_rows = BAND_ROWS.max(top_off).min(wh);
        let mut band_buf = std::mem::take(&mut self.band_buf);
        if let Ok(need) = safe_alloc::checked_bitmap_len(ww, band_rows, 1, "window band") {
            if band_buf.len() < need {
                if band_buf.try_reserve_exact(need - band_buf.len()).is_err() {
                    self.side_buf = if has_sidebar { side_buf } else { Vec::new() };
                    self.overlay_buf = if has_overlay { overlay_buf } else { Vec::new() };
                    self.ui_scratch_buf = ui_scratch_buf;
                    return;
                }
            }
            band_buf.resize(need, BG_COLOR);
            if band_buf.capacity() > need.saturating_mul(2) {
                band_buf.shrink_to(need);
            }
        } else {
            self.side_buf = if has_sidebar { side_buf } else { Vec::new() };
            self.overlay_buf = if has_overlay { overlay_buf } else { Vec::new() };
            self.ui_scratch_buf = ui_scratch_buf;
            return;
        }

        let mut y0 = 0u32;
        while y0 < wh {
            let bh = band_rows.min(wh - y0);
            let band = &mut band_buf[..(ww as usize) * (bh as usize)];
            band.fill(BG_COLOR);
            if y0 == 0 {
                tabbar::draw(band, ww, bh, scale, self.tabs.items(), self.tabs.active_index(), self.tabbar_hover, self.text.as_mut());
                if self.show_toolbar {
                    let tl = toolbar::compute_layout(tab_h, ww, scale);
                    toolbar::draw(band, ww, bh, scale, &tl, &info, &self.page_box, self.text.as_mut());
                }
                if find_h > 0 {
                    let f_hover = self.findbar_hover;
                    if let Some(find) = self.tabs.active_tab_mut().and_then(|t| t.find.as_mut()) {
                        let fl = findbar::compute_layout(tab_h + tool_h, ww, scale);
                        findbar::draw(band, ww, bh, scale, &fl, find, f_hover, self.text.as_mut());
                    }
                }
            }
            if y0 + bh > top_off {
                let pdf_y0 = y0.max(top_off);
                let band_pdf_h = (y0 + bh) - pdf_y0;
                let band_y_off = (pdf_y0 - top_off) as i32;
                let off = (pdf_y0 - y0) as usize * ww as usize;
                self.render_pdf_band(&mut band[off..], &mut ui_scratch_buf, ww, doc_x, doc_w, pdf_h, band_y_off, band_pdf_h, pdf_scale, scale);
            }
            if has_sidebar {
                if let Some(sl) = &side_layout {
                    composite_left_strip(band, ww, bh, y0, sl.rect.y, sl.rect.w, &side_buf);
                }
            }
            if has_overlay {
                composite_masked_band(band, ww, bh, y0, &overlay_buf);
            }
            on_band(y0, bh, band);
            y0 += bh;
        }
        self.band_buf = band_buf;
        self.side_buf = if has_sidebar { side_buf } else { Vec::new() };
        self.overlay_buf = if has_overlay { overlay_buf } else { Vec::new() };
        let keep_scratch = self.tabs.is_empty()
            || self.active_flow_open.is_some()
            || self.tabs.active_tab().is_some_and(|t| t.failed_reason.is_some());
        self.ui_scratch_buf = if keep_scratch { ui_scratch_buf } else { Vec::new() };
    }

    fn render_sidebar_strip(&mut self, buf: &mut Vec<u32>, side_layout: &Option<SidebarLayout>, win_h: u32) -> bool {
        let Some(sl) = side_layout.as_ref() else {
            *buf = Vec::new();
            return false;
        };
        let Ok(len) = safe_alloc::checked_bitmap_len(sl.rect.w, win_h, 1, "sidebar") else {
            return false;
        };
        if buf.len() < len && buf.try_reserve_exact(len - buf.len()).is_err() {
            return false;
        }
        buf.resize(len, BG_COLOR);
        if buf.capacity() > len.saturating_mul(2) {
            buf.shrink_to(len);
        }
        buf[..len].fill(BG_COLOR);
        let active_path = self.tabs.active_tab().map(|t| t.path.as_path());
        let bms = self.tabs.active_tab().map_or(&[][..], |t| &t.bookmarks);
        sidebar::draw(&mut buf[..len], sl.rect.w, win_h, sl, &mut self.sidebar, active_path, bms, self.text.as_mut());
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn render_overlay_mask(
        &mut self,
        buf: &mut Vec<u32>,
        ww: u32,
        wh: u32,
        scale: f64,
        _tab_h: u32,
        top_off: u32,
        note_anchor: Option<RectPx>,
    ) -> bool {
        let show_menu_tip = self.popup_menu.is_open()
            && (self.popup_menu.hovered_search_browser_rect(self.cursor_pos.0, self.cursor_pos.1).is_some()
                || self.popup_menu.hovered_recent_index(self.cursor_pos.0, self.cursor_pos.1).is_some()
                || self.tabs.active_tab().is_some_and(|t| {
                    (!t.supports_annotations || !t.supports_text)
                        && self
                            .popup_menu
                            .hovered_disabled_for_file(self.cursor_pos.0, self.cursor_pos.1, t.supports_text, t.supports_annotations)
                            .is_some()
                }));
        let draw_tip = (!self.popup_menu.is_open() || show_menu_tip) && self.shortcuts_panel.is_none() && self.settings_panel.is_none() && self.extract_panel.is_none() && self.tooltip.is_some();
        if self.note_editor.is_none() && !self.popup_menu.is_open() && self.tool_panel.open_kind().is_none() && self.shortcuts_panel.is_none() && self.settings_panel.is_none() && self.extract_panel.is_none() && !self.default_reader_modal_open && self.error_modal.is_none() && !draw_tip {
            *buf = Vec::new();
            return false;
        }
        let Ok(len) = safe_alloc::checked_bitmap_len(ww, wh, 1, "overlay mask") else {
            return false;
        };
        if buf.len() < len && buf.try_reserve_exact(len - buf.len()).is_err() {
            return false;
        }
        buf.resize(len, 0xFF00_0000u32);
        if buf.capacity() > len.saturating_mul(2) {
            buf.shrink_to(len);
        }
        buf[..len].fill(0xFF00_0000u32);
        let slice = &mut buf[..len];
        if let Some(ed) = &mut self.note_editor {
            let anchor = note_anchor.unwrap_or(RectPx { x: 40, y: top_off + 20, w: 22, h: 22 });
            ed.draw(slice, ww, wh, scale, anchor, top_off, self.text.as_mut());
        }
        if self.popup_menu.is_open() {
            self.popup_menu.draw(slice, ww, wh, scale, self.text.as_mut());
        }
        if let Some(kind) = self.tool_panel.open_kind() {
            let view = panel_view(&self.tool_colors, self.marker_tool, kind);
            self.tool_panel.draw(slice, ww, wh, scale, view, self.text.as_mut());
        }
        if let Some(panel) = &mut self.shortcuts_panel {
            panel.draw(slice, ww, wh, scale, &self.key_bindings, self.text.as_mut());
        }
        if let Some(sp) = &mut self.settings_panel {
            sp.draw(slice, ww, wh, scale, &self.prefs, self.text.as_mut());
        }
        if let Some(panel) = &mut self.extract_panel {
            panel.draw(slice, ww, wh, scale, self.text.as_mut());
        }
        if self.default_reader_modal_open {
            draw_default_reader_modal(slice, ww, wh, scale, self.default_reader_hover, self.text.as_mut());
        }
        if let Some(msg) = &self.error_modal {
            draw_error_modal(slice, ww, wh, scale, msg, self.error_modal_hover, self.text.as_mut());
        }
        if draw_tip {
            if let Some(tip) = &self.tooltip {
                tooltip::draw(slice, ww, wh, scale, &self.key_bindings, tip, self.text.as_mut());
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pdf_band(
        &mut self,
        dst: &mut [u32],
        scratch: &mut Vec<u32>,
        win_w: u32,
        doc_x: u32,
        doc_w: u32,
        full_pdf_h: u32,
        band_y_off: i32,
        band_pdf_h: u32,
        pdf_scale: f32,
        scale: f64,
    ) {
        if self.tabs.is_empty() {
            if let Some(job) = &self.active_flow_open {
                let msg = format!("Preparing document... {}% (Esc to cancel)", job.pct);
                draw_empty_hint_band(dst, scratch, win_w, doc_x, doc_w, full_pdf_h, band_y_off, band_pdf_h, scale, &msg, self.text.as_mut());
            } else {
                draw_empty_screen_band(
                    dst, scratch, win_w, doc_x, doc_w, full_pdf_h, band_y_off, band_pdf_h, scale,
                    &self.recent_cache, self.empty_recent_hover, self.last_error.as_deref(), self.text.as_mut(),
                );
            }
            return;
        }
        if let Some(reason) = self.tabs.active_tab().and_then(|t| t.failed_reason.as_deref()) {
            let msg = format!("This page could not be displayed ({reason})");
            draw_empty_hint_band(dst, scratch, win_w, doc_x, doc_w, full_pdf_h, band_y_off, band_pdf_h, scale, &msg, self.text.as_mut());
            return;
        }
        if self.thumb_grid.is_some() {
            if band_y_off == 0 {
                self.submit_missing_thumbs(doc_w, full_pdf_h, scale);
            }
            if let (Some(grid), Some(tab)) = (&self.thumb_grid, self.tabs.active_tab()) {
                grid.draw_band(
                    dst, win_w, band_y_off, band_pdf_h, doc_x, doc_w, 0, full_pdf_h,
                    tab.page_sizes.len(), tab.page, &tab.page_sizes, scale, self.text.as_mut(),
                );
            }
            return;
        }
        let split_geom = self.split_view.as_ref().map(|_| split_view::compute_geometry(doc_x, doc_w, scale));
        let main_doc_w = split_geom.map_or(doc_w, |g| g.left_w);
        if let Some((layout, tab)) = self.layout.as_ref().zip(self.tabs.active_tab()) {
            blit_layout(dst, win_w, doc_x, main_doc_w, full_pdf_h, band_y_off, band_pdf_h, layout, tab.scroll_x, tab.scroll_y, &self.cached_regions, &self.page_previews, render_scale_for(tab.zoom_percent, scale), tab.rotation);
            apply_reading_mode_band(dst, doc_x, win_w, band_pdf_h, self.prefs.reading_mode);
            if !self.forms.fields.is_empty() {
                draw_form_fields_band(
                    dst, win_w, doc_x, main_doc_w, full_pdf_h, band_y_off, band_pdf_h,
                    layout, tab.scroll_x, tab.scroll_y, &tab.page_sizes, tab.rotation, pdf_scale,
                    &self.forms, self.text.as_mut(),
                );
            }
            blend_annotations(dst, win_w, doc_x, main_doc_w, full_pdf_h, band_y_off, band_pdf_h, layout, tab.scroll_x, tab.scroll_y, &tab.page_sizes, tab.rotation, pdf_scale, scale, tab.annots.items(), tab.selected_annot);
            if let Some(drag) = &self.ink_drag {
                let tool = if drag.is_highlighter { AnnotKind::Highlight } else { AnnotKind::Ink };
                blend_active_ink(dst, win_w, doc_x, main_doc_w, full_pdf_h, band_y_off, band_pdf_h, layout, tab.scroll_x, tab.scroll_y, &tab.page_sizes, tab.rotation, pdf_scale, &drag.page_strokes, self.tool_colors.thickness_of(tool), self.tool_colors.color_of(tool), drag.is_highlighter);
            }
            if let Some(sel) = tab.selection {
                blend_selection_highlights(dst, win_w, doc_x, main_doc_w, full_pdf_h, band_y_off, band_pdf_h, layout, tab.scroll_x, tab.scroll_y, &tab.page_sizes, tab.rotation, pdf_scale, &self.page_texts, sel);
            }
            if let Some(find) = tab.find.as_ref() {
                blend_highlights(dst, win_w, doc_x, main_doc_w, full_pdf_h, band_y_off, band_pdf_h, layout, tab.scroll_x, tab.scroll_y, &tab.page_sizes, tab.rotation, pdf_scale, find);
            }
            draw_bookmark_ribbons(dst, win_w, doc_x, main_doc_w, full_pdf_h, band_y_off, band_pdf_h, layout, tab.scroll_x, tab.scroll_y, &tab.bookmarks, scale);
        }
        if let (Some(sv), Some(g)) = (&self.split_view, split_geom) {
            let (title, count) = self
                .tabs
                .active_tab()
                .map_or(("", 0), |t| (t.title.as_str(), t.page_sizes.len()));
            sv.draw_right_band(dst, win_w, g, full_pdf_h, band_y_off, band_pdf_h, BG_COLOR, scale, title, count, self.text.as_mut());
            apply_reading_mode_band(dst, g.right_x, win_w, band_pdf_h, self.prefs.reading_mode);
        }
        if let Some(job) = &self.active_flow_open {
            let msg = format!("Preparing document... {}% (Esc to cancel)", job.pct);
            draw_preparing_banner_band(dst, scratch, win_w, doc_x, doc_w, band_y_off, band_pdf_h, scale, &msg, self.text.as_mut());
        }
    }

    fn show_error_modal(&mut self, msg: &str) {
        self.error_modal = Some(msg.to_string());
        self.error_modal_hover = false;
        self.request_redraw();
    }

    fn empty_recent_cards(&self) -> Option<(u32, Vec<recent::RecentCard>)> {
        let w = self.window.as_ref()?;
        let size = w.inner_size();
        let scale = effective_scale(w);
        let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
        let top_off = tab_h + tool_h + find_h;
        let full_pdf_h = size.height.saturating_sub(top_off);
        let doc_x = self.doc_origin_x(w);
        let doc_w = size.width.saturating_sub(doc_x);
        let (_, _, cards) = recent::compute_empty_layout(doc_x, doc_w, full_pdf_h, scale, &self.recent_cache);
        Some((top_off, cards))
    }

    fn empty_recent_card_at(&self, x: f64, y: f64) -> Option<usize> {
        let (top_off, cards) = self.empty_recent_cards()?;
        if y < top_off as f64 {
            return None;
        }
        recent::hit_test_cards(&cards, x, y - top_off as f64)
    }

    fn empty_recent_card_info_at(&self, x: f64, y: f64) -> Option<(RectPx, PathBuf)> {
        let (top_off, cards) = self.empty_recent_cards()?;
        if y < top_off as f64 {
            return None;
        }
        let idx = recent::hit_test_cards(&cards, x, y - top_off as f64)?;
        let c = &cards[idx];
        Some((RectPx { x: c.rect.x, y: c.rect.y + top_off, w: c.rect.w, h: c.rect.h }, c.full_path.clone()))
    }

    fn handle_external_paths(&mut self, paths: Vec<PathBuf>) {
        if let Some(w) = &self.window {
            single_instance::bring_window_to_front(w);
        }
        for path in paths {
            if single_instance::is_supported_external_path(&path) {
                self.start_open_path(&path);
            }
        }
    }

    fn toggle_thumbnail_grid(&mut self) {
        if self.thumb_grid.is_some() {
            self.thumb_grid = None;
            self.render_queue.cancel_thumbs();
            self.update_cursor_icon();
            self.request_redraw();
            return;
        }
        let (Some(w), Some(tab)) = (&self.window, self.tabs.active_tab()) else { return };
        let size = w.inner_size();
        let scale = effective_scale(w);
        let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
        let pdf_h = size.height.saturating_sub(tab_h + tool_h + find_h);
        let doc_x = self.doc_origin_x(w);
        let doc_w = size.width.saturating_sub(doc_x);
        self.thumb_grid = Some(thumb_grid::ThumbnailGrid::new(tab.page, tab.page_sizes.len(), doc_w, pdf_h, scale));
        self.update_cursor_icon();
        self.request_redraw();
    }

    fn toggle_split_view(&mut self) {
        if self.split_view.as_ref().is_some_and(|sv| sv.is_same_file()) {
            self.split_view = None;
            self.request_redraw();
            return;
        }
        let Some(tab) = self.tabs.active_tab() else { return };
        self.thumb_grid = None;
        self.render_queue.cancel_thumbs();
        self.split_view = Some(split_view::SplitView::new_same_file(tab.page, tab.page_sizes.len()));
        self.request_redraw();
    }

    fn open_file_in_split_view(&mut self) {
        let Some(window) = self.window.as_ref().cloned() else { return };
        let Some(path) = menu::open_pdf_dialog(&window) else { return };
        let doc = match crash::guard_call(|| open_viewer_doc(&path, None)) {
            Ok(Ok(d)) => d,
            Ok(Err(err)) => {
                self.show_error_modal(&err);
                return;
            }
            Err(err) => {
                self.show_error_modal(&err);
                return;
            }
        };
        let count = doc.page_count();
        let page_sizes: Vec<(f32, f32)> = (0..count).map(|p| doc.page_size(p, 0)).collect();
        let title = tabs::file_title(&path);
        self.thumb_grid = None;
        self.render_queue.cancel_thumbs();
        self.split_view = Some(split_view::SplitView::new_other_file(title, doc, page_sizes));
        self.request_redraw();
    }

    fn update_thumb_hover(&mut self, x: f64, y: f64) -> bool {
        if self.thumb_grid.is_none() {
            return false;
        }
        let Some((doc_x, doc_w, top_off, pdf_h, count, scale)) = self.window.as_ref().zip(self.tabs.active_tab()).map(|(w, tab)| {
            let size = w.inner_size();
            let scale = effective_scale(w);
            let (tab_h, tool_h, find_h) = self.top_bars(w, size.height);
            let top_off = tab_h + tool_h + find_h;
            let pdf_h = size.height.saturating_sub(top_off);
            let doc_x = self.doc_origin_x(w);
            let doc_w = size.width.saturating_sub(doc_x);
            (doc_x, doc_w, top_off, pdf_h, tab.page_sizes.len(), scale)
        }) else {
            return false;
        };
        let Some(grid) = &mut self.thumb_grid else { return false };
        let next = grid.hit_test(x, y, doc_x, doc_w, top_off, pdf_h, count, scale);
        let changed = grid.hover != next;
        grid.hover = next;
        changed
    }

    fn submit_missing_thumbs(&mut self, doc_w: u32, view_h: u32, scale: f64) {
        let Some(grid) = &mut self.thumb_grid else { return };
        let Some(tab) = self.tabs.active_tab() else { return };
        let page_count = tab.page_sizes.len();
        let m = thumb_grid::GridMetrics::compute(doc_w, page_count, scale);
        let (start, end) = m.visible_range(page_count, view_h, grid.scroll_y);
        let keep_start = start.saturating_sub(m.cols);
        let keep_end = (end + m.cols).min(page_count);
        grid.evict_outside(keep_start, keep_end);
        let Some(doc) = tab.document.as_deref() else { return };
        let backing = doc.clone_pdf_backing();
        if let Some(ref b) = backing {
            if let Ok(mut docs) = self.render_docs.lock() {
                docs.entry(tab.id).or_insert_with(|| Arc::clone(b));
            }
        }
        let doc_id = tab.id;
        let rotation = tab.rotation;
        for p in start..end {
            if grid.thumbs.contains_key(&p) || grid.pending.contains(&p) {
                continue;
            }
            let (pw, ph) = tab.page_sizes.get(p).copied().unwrap_or((595.0, 842.0));
            let (pw_r, ph_r) = document::rotated_size(pw, ph, rotation);
            let (tw, th, t_scale) = thumb_grid::fit_thumb_dims(pw_r, ph_r, m.thumb_w, m.thumb_h);
            if backing.is_some() {
                let job_id = self.next_render_job_id;
                self.next_render_job_id += 1;
                grid.pending.insert(p);
                self.render_queue.submit(render_worker::RenderJob {
                    job_id,
                    doc_id,
                    generation: self.render_generation,
                    page: p,
                    scale: t_scale,
                    rotation,
                    region: render_worker::RegionPx { x: 0, y: 0, w: tw, h: th },
                    skip_annotations: Vec::new(),
                    is_thumb: true,
                });
            } else if let Ok(Ok(bmp)) = crash::guard_call(|| doc.render_region(p, t_scale, rotation, 0, 0, tw, th, &[])) {
                let len = (bmp.width as usize).saturating_mul(bmp.height as usize).saturating_mul(3);
                let mut rgb = Vec::new();
                if rgb.try_reserve_exact(len).is_ok() {
                    for px in bmp.pixels.chunks_exact(4) {
                        rgb.extend_from_slice(&px[..3]);
                    }
                    grid.thumbs.insert(p, thumb_grid::ThumbBitmap { w: bmp.width, h: bmp.height, rgb });
                }
            }
        }
    }

    fn try_handle_form_press(&mut self, cx: f64, cy: f64) -> bool {
        let Some((page, px, py)) = self.screen_to_page(cx, cy, false) else { return false };
        let Some(fid) = self.forms.hit_test(page, px, py) else { return false };
        let Some(kind) = self.forms.get(fid).map(|f| f.kind) else { return false };
        match kind {
            acroform::FormFieldKind::Checkbox | acroform::FormFieldKind::Radio => {
                if self.forms.toggle_button(fid) {
                    self.invalidate_page_for_form(page);
                    self.update_title();
                    self.request_redraw();
                }
                true
            }
            acroform::FormFieldKind::Text { .. } => {
                if self.forms.focus_text(fid) {
                    self.invalidate_page_for_form(page);
                    self.request_redraw();
                    return true;
                }
                false
            }
        }
    }

    fn invalidate_page_for_form(&mut self, page: usize) {
        self.cached_regions.retain(|r| r.page_index != page);
        self.pending_sharp_pages.remove(&page);
    }

    fn handle_form_input_key(&mut self, event: &KeyEvent, ctrl: bool, shift: bool) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) | Key::Named(NamedKey::Enter) => {
                if self.forms.blur_text() {
                    self.update_title();
                    self.request_redraw();
                }
            }
            Key::Named(NamedKey::Tab) => {
                let cur_id = self.forms.active_field;
                self.forms.sync_active_text();
                let text_ids: Vec<(u64, usize)> = self
                    .forms
                    .fields
                    .iter()
                    .filter(|f| !f.read_only && matches!(f.kind, acroform::FormFieldKind::Text { .. }))
                    .map(|f| (f.id, f.page))
                    .collect();
                if let Some(pos) = cur_id.and_then(|id| text_ids.iter().position(|&(i, _)| i == id)) {
                    let next_pos = if shift {
                        (pos + text_ids.len() - 1) % text_ids.len()
                    } else {
                        (pos + 1) % text_ids.len()
                    };
                    let (nid, npage) = text_ids[next_pos];
                    self.forms.focus_text(nid);
                    self.invalidate_page_for_form(npage);
                    self.request_redraw();
                }
            }
            _ => {
                let res = self.forms.input.handle_key(event, ctrl);
                if self.forms.sync_active_text() {
                    if let Some(p) = self.forms.active_field.and_then(|id| self.forms.get(id)).map(|f| f.page) {
                        self.invalidate_page_for_form(p);
                    }
                    self.update_title();
                }
                if res.redraw {
                    self.request_redraw();
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_form_fields_band(
    dst: &mut [u32],
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    layout: &Layout,
    scroll_x: i64,
    scroll_y: i64,
    page_sizes: &[(f32, f32)],
    rotation: u16,
    pdf_scale: f32,
    forms: &acroform::FormStore,
    mut tr: Option<&mut TextRenderer>,
) {
    let (win_y0, win_y1) = visible_doc_span(full_pdf_h, layout.total_height, scroll_y);
    let doc_win_y = layout::doc_window_y(full_pdf_h, layout.total_height, scroll_y) - band_y_off as i64;
    for p in layout.visible_pages(win_y0, win_y1) {
        let &(bw, bh) = page_sizes.get(p.page_index).unwrap_or(&(595.0, 842.0));
        let page_win_x = doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x);
        let page_win_y = doc_win_y + p.top;
        for f in &forms.fields {
            if f.page != p.page_index {
                continue;
            }
            let focused = forms.active_field == Some(f.id);
            if !f.modified && !focused {
                continue;
            }
            let r = f.rect;
            let (ubw, ubh) = (bw as f64, bh as f64);
            let c0 = rotate_point(ubw, ubh, r.x as f64, r.y as f64, rotation);
            let c1 = rotate_point(ubw, ubh, (r.x + r.width) as f64, (r.y + r.height) as f64, rotation);
            let x0 = page_win_x as i32 + (c0.0.min(c1.0) * pdf_scale as f64).round() as i32;
            let y0 = page_win_y as i32 + (c0.1.min(c1.1) * pdf_scale as f64).round() as i32;
            let x1 = page_win_x as i32 + (c0.0.max(c1.0) * pdf_scale as f64).round() as i32;
            let y1 = page_win_y as i32 + (c0.1.max(c1.1) * pdf_scale as f64).round() as i32;
            let fw = (x1 - x0).max(1) as u32;
            let fh = (y1 - y0).max(1) as u32;
            if y1 <= 0 || y0 >= band_pdf_h as i32 || x1 <= doc_x as i32 || x0 >= (doc_x + doc_w) as i32 {
                continue;
            }
            let border = if focused { 0x006A_9EFF } else { 0x0060_6060 };
            fill_rect_clipped_i32(dst, win_w, band_pdf_h, x0, y0, fw as i32, fh as i32, 0x00FF_FFFF);
            stroke_rect_clipped_i32(dst, win_w, band_pdf_h, x0, y0, fw as i32, fh as i32, border);
            match f.kind {
                acroform::FormFieldKind::Text { .. } => {
                    if let Some(ren) = tr.as_deref_mut() {
                        let px = (f.font_size * pdf_scale).clamp(8.0, 48.0);
                        let pad = (3.0 * pdf_scale).round().max(1.0) as i32;
                        let tx = x0 + pad;
                        let tw = fw.saturating_sub(pad as u32 * 2).max(1);
                        let txt = if focused { forms.input.text.as_str() } else { f.value.as_str() };
                        ren.draw_text_in_rect(dst, win_w, band_pdf_h, tx, y0, tw, fh, txt, px, 0x0010_1010, false, false);
                    }
                }
                acroform::FormFieldKind::Checkbox => {
                    if f.checked {
                        let pad = ((fw.min(fh) as f32) * 0.22).round().max(2.0) as i32;
                        fill_rect_clipped_i32(dst, win_w, band_pdf_h, x0 + pad, y0 + pad, (fw as i32 - pad * 2).max(1), (fh as i32 - pad * 2).max(1), 0x002B_6CB0);
                    }
                }
                acroform::FormFieldKind::Radio => {
                    if f.checked {
                        let pad = ((fw.min(fh) as f32) * 0.28).round().max(2.0) as i32;
                        fill_rect_clipped_i32(dst, win_w, band_pdf_h, x0 + pad, y0 + pad, (fw as i32 - pad * 2).max(1), (fh as i32 - pad * 2).max(1), 0x002B_6CB0);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rect_clipped_i32(dst: &mut [u32], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, col: u32) {
    let x0 = x.max(0) as u32;
    let y0 = y.max(0) as u32;
    let x1 = (x + rw).min(w as i32).max(0) as u32;
    let y1 = (y + rh).min(h as i32).max(0) as u32;
    for row in y0..y1 {
        let s = row as usize * w as usize + x0 as usize;
        let e = row as usize * w as usize + x1 as usize;
        if e <= dst.len() {
            dst[s..e].fill(col);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rect_clipped_i32(dst: &mut [u32], w: u32, h: u32, x: i32, y: i32, rw: i32, rh: i32, col: u32) {
    fill_rect_clipped_i32(dst, w, h, x, y, rw, 1, col);
    fill_rect_clipped_i32(dst, w, h, x, y + rh - 1, rw, 1, col);
    fill_rect_clipped_i32(dst, w, h, x, y, 1, rh, col);
    fill_rect_clipped_i32(dst, w, h, x + rw - 1, y, 1, rh, col);
}

fn composite_left_strip(band: &mut [u32], win_w: u32, bh: u32, y0: u32, side_y: u32, side_w: u32, side_buf: &[u32]) {
    let w = (side_w.min(win_w)) as usize;
    let start_y = y0.max(side_y);
    for y in start_y..y0 + bh {
        let src = (y as usize) * (side_w as usize);
        let dst = ((y - y0) as usize) * (win_w as usize);
        band[dst..dst + w].copy_from_slice(&side_buf[src..src + w]);
    }
}

fn composite_masked_band(band: &mut [u32], win_w: u32, bh: u32, y0: u32, overlay: &[u32]) {
    for row in 0..bh as usize {
        let g = (y0 as usize + row) * (win_w as usize);
        let d = row * (win_w as usize);
        for x in 0..win_w as usize {
            let px = overlay[g + x];
            if px != 0xFF00_0000 {
                band[d + x] = px;
            }
        }
    }
}

fn blit_band_to_hdc(hdc: windows_sys::Win32::Graphics::Gdi::HDC, y0: u32, win_w: u32, bh: u32, band: &[u32]) {
    if win_w == 0 || bh == 0 {
        return;
    }
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = win_w as i32;
    bmi.bmiHeader.biHeight = -(bh as i32);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    unsafe {
        SetDIBitsToDevice(
            hdc,
            0,
            y0 as i32,
            win_w,
            bh,
            0,
            0,
            0,
            bh,
            band.as_ptr() as *const _,
            &bmi,
            DIB_RGB_COLORS,
        );
    }
}

impl ApplicationHandler<AppEvent> for ViewerApp {
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(ref bb) = self.back_buffer {
            let deadline = bb.last_paint + std::time::Duration::from_secs(3);
            if Instant::now() >= deadline {
                self.back_buffer = None;
                self.page_previews.clear();
                self.page_previews.shrink_to_fit();
                self.cached_regions.shrink_to_fit();
                self.band_buf = Vec::new();
                self.side_buf = Vec::new();
                self.overlay_buf = Vec::new();
                // Return freed heap pages promptly to Windows after painting goes idle.
                unsafe {
                    windows_sys::Win32::System::Memory::HeapCompact(
                        windows_sys::Win32::System::Memory::GetProcessHeap(),
                        0,
                    );
                }
                event_loop.set_control_flow(ControlFlow::Wait);
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            }
        }
    }
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Search(ev) => self.handle_search_event(ev),
            AppEvent::Print(ev) => self.handle_print_event(ev),
            AppEvent::Extract(ev) => self.handle_extract_event(ev),
            AppEvent::FlowOpen(ev) => self.handle_flow_open_event(ev),
            AppEvent::Render(res) => self.handle_render_result(res),
            AppEvent::RecoveryTick => self.handle_recovery_tick(),
            AppEvent::OpenExternalPaths(paths) => self.handle_external_paths(paths),
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (init_w, init_h) = self.initial_window_size();
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("OharaPDF")
            .with_decorations(false)
            .with_inner_size(LogicalSize::new(init_w, init_h));
        if let Some(icon) = load_window_icon() {
            attrs = attrs.with_window_icon(Some(icon));
        }
        #[cfg(feature = "memstats")]
        if std::env::var_os("PDF_SPIKE_MEMSTATS_SUITE").is_some()
            || std::env::var_os("PDF_SPIKE_MEMSTATS_FLOW").is_some()
            || std::env::var_os("PDF_SPIKE_MEMSTATS_MD").is_some()
            || std::env::var_os("PDF_SPIKE_MEMSTATS_EPUB").is_some()
        {
            attrs = attrs.with_maximized(true);
        }

        let Ok(window) = event_loop.create_window(attrs) else {
            event_loop.exit();
            return;
        };
        let window = Rc::new(window);
        let size = window.inner_size();
        self.last_win_size = (size.width, size.height);
        self.window = Some(window.clone());
        self.rebuild_layout();
        self.restore_active_lastpos();
        self.clamp_scroll_and_page();
        self.update_title();
        self.check_and_restore_recovery();
        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.request_exit(event_loop),
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
                if !self.modifiers.control_key() {
                    self.zoom_wheel_accum = 0.0;
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_pos = (position.x, position.y);
                self.handle_cursor_move(position.x, position.y);
            }
            WindowEvent::CursorLeft { .. } => {
                let mut redraw = self.tooltip.take().is_some();
                if self.clear_all_hover_states() {
                    redraw = true;
                }
                if redraw {
                    self.request_redraw();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_mouse_click(event_loop, state, button);
            }
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(event_loop, event),
            WindowEvent::PinchGesture { delta, .. } => self.handle_pinch_gesture(delta),
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx0, dy0) = match delta {
                    winit::event::MouseScrollDelta::LineDelta(x, y) => (x, y),
                    winit::event::MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32),
                };
                if dx0 == 0.0 && dy0 == 0.0 {
                    return;
                }
                if self.popup_menu.is_open() || self.tool_panel.is_open() || self.tooltip.take().is_some() {
                    self.popup_menu.close();
                    self.tool_panel.close();
                    self.tooltip = None;
                    self.recolor_target = None;
                    self.eat_release = false;
                    self.request_redraw();
                }
                self.handle_wheel(delta);
            }
            WindowEvent::Focused(false) => {
                self.drag_state = None;
                self.ink_drag = None;
                self.note_drag = None;
                self.sidebar.resizing = false;
                self.set_cursor_icon(CursorIcon::Default);
                let hover_cleared = self.clear_all_hover_states();
                let closed_sc = self.shortcuts_panel.take().is_some();
                let closed_ex = self.extract_panel.take().is_some();
                let closed_note = self.close_note_editor().is_some();
                if hover_cleared || closed_sc || closed_ex || closed_note || self.popup_menu.is_open() || self.tool_panel.is_open() || self.tooltip.take().is_some() {
                    self.popup_menu.close();
                    self.tool_panel.close();
                    self.tooltip = None;
                    self.recolor_target = None;
                    self.eat_release = false;
                    self.request_redraw();
                }
            }
            WindowEvent::Moved(_) => {
                self.drag_state = None;
                self.ink_drag = None;
                self.sidebar.resizing = false;
                self.set_cursor_icon(CursorIcon::Default);
                if self.popup_menu.is_open() || self.tool_panel.is_open() || self.tooltip.take().is_some() {
                    self.popup_menu.close();
                    self.tool_panel.close();
                    self.tooltip = None;
                    self.recolor_target = None;
                    self.eat_release = false;
                    self.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.start_open_path(&path);
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                let (cur_page, cur_off_pt) = self.current_page_offset_pt();
                self.close_note_editor();
                self.popup_menu.close();
                self.tool_panel.close();
                self.shortcuts_panel = None;
                self.settings_panel = None;
                self.extract_panel = None;
                self.tooltip = None;
                self.recolor_target = None;
                self.eat_release = false;
                self.cached_regions.clear();
                self.text = TextRenderer::load().ok();
                self.rebuild_layout();
                self.jump_to_page_offset(cur_page, cur_off_pt);
                self.refresh_view();
            }
            WindowEvent::Resized(size) => {
                if self.popup_menu.is_open() || self.tool_panel.is_open() || self.tooltip.take().is_some() {
                    self.popup_menu.close();
                    self.tool_panel.close();
                    self.tooltip = None;
                    self.recolor_target = None;
                    self.eat_release = false;
                    self.request_redraw();
                }
                if (size.width, size.height) != self.last_win_size {
                    self.last_win_size = (size.width, size.height);
                    self.clamp_scroll_and_page();
                    self.update_title();
                    self.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                #[cfg(feature = "memstats")]
                if std::env::var_os("PDF_SPIKE_MEMSTATS_SUITE").is_some() && !self.memstats_suite_done {
                    self.run_memstats_suite_once(event_loop);
                    return;
                }
                #[cfg(feature = "memstats")]
                if std::env::var_os("PDF_SPIKE_MEMSTATS_FLOW").is_some() && !self.memstats_suite_done {
                    self.run_memstats_flow_suite(event_loop);
                    return;
                }
                #[cfg(feature = "memstats")]
                if std::env::var_os("PDF_SPIKE_MEMSTATS_MD").is_some() && !self.memstats_suite_done {
                    self.run_memstats_md_suite(event_loop);
                    return;
                }
                #[cfg(feature = "memstats")]
                if std::env::var_os("PDF_SPIKE_MEMSTATS_EPUB").is_some() && !self.memstats_suite_done {
                    self.run_memstats_epub_suite(event_loop);
                    return;
                }
                self.draw();
            }
            _ => {}
        }
    }
}

impl ViewerApp {
    fn initial_window_size(&self) -> (f32, f32) {
        if let Some(tab) = self.tabs.active_tab() {
            if let Some(&(w, h)) = tab.page_sizes.get(tab.page) {
                let (rw, rh) = document::rotated_size(w, h, tab.rotation);
                let init_w = (rw * 96.0 / 72.0 + 40.0).clamp(480.0, 1100.0);
                let init_h = (rh * 96.0 / 72.0 + 102.0).clamp(480.0, 900.0);
                return (init_w, init_h);
            }
        }
        (900.0, 700.0)
    }
}

fn load_window_icon() -> Option<winit::window::Icon> {
    const ICON_PNG: &[u8] = include_bytes!("../oharapdf_icon.png");
    let img = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

fn clamp_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

fn visible_doc_span(view_h: u32, total_height: i64, scroll_y: i64) -> (i64, i64) {
    if total_height <= view_h as i64 {
        (0, total_height)
    } else {
        let y0 = scroll_y.max(0);
        (y0, y0.saturating_add(view_h as i64).min(total_height))
    }
}

#[allow(clippy::too_many_arguments)]
fn ensure_page_region(
    cached_regions: &mut Vec<PageRegion>,
    doc: &dyn Document,
    scale: f32,
    rotation: u16,
    win_w: u32,
    pdf_h: u32,
    scroll_x: i64,
    max_width: i64,
    win_y0: i64,
    win_y1: i64,
    need_y0: i64,
    need_y1: i64,
    p: PageBox,
    skip_annotations: &[(u32, i32)],
) -> Result<(), String> {
    let page_win_x = layout::doc_item_window_x(win_w, max_width, p.left, scroll_x);
    let vx0 = (-page_win_x).max(0) as u32;
    let vx1 = (win_w as i64 - page_win_x).clamp(0, p.width as i64) as u32;
    let vw = vx1.saturating_sub(vx0);
    if vw == 0 {
        return Ok(());
    }

    let p_bot = p.top.saturating_add(p.height as i64);
    let vis_y0 = (win_y0.max(p.top) - p.top) as u32;
    let vis_y1 = (win_y1.min(p_bot).saturating_sub(p.top)) as u32;
    let marg_y0 = (need_y0.max(p.top) - p.top) as u32;
    let marg_y1 = (need_y1.min(p_bot).saturating_sub(p.top)) as u32;
    let in_view = vis_y0 < vis_y1;
    let (check_y0, check_y1) = if in_view { (vis_y0, vis_y1) } else { (marg_y0, marg_y1) };
    if check_y0 >= check_y1 {
        return Ok(());
    }

    let check_h = check_y1 - check_y0;
    let already_cached = if in_view {
        cached_regions.iter().any(|r| r.page_index == p.page_index && r.covers(vx0, check_y0, vw, check_h, scale, rotation))
    } else {
        cached_regions.iter().any(|r| r.page_index == p.page_index && r.covers(vx0, check_y0, vw, 1, scale, rotation))
    };
    if already_cached {
        return Ok(());
    }

    cached_regions.retain(|r| r.page_index != p.page_index);
    let margin = (pdf_h / 8) as i64;
    let reg_y0 = (win_y0.saturating_sub(margin).max(p.top) - p.top) as u32;
    let reg_y1 = (win_y1.saturating_add(margin).min(p_bot).saturating_sub(p.top)) as u32;
    let reg_h = reg_y1.saturating_sub(reg_y0).max(1);

    let bitmap = doc.render_region(p.page_index, scale, rotation, vx0, reg_y0, vw, reg_h, skip_annotations)?;
    cached_regions.push(PageRegion::from_bitmap(p.page_index, vx0, reg_y0, scale, rotation, bitmap));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn blit_layout(
    dst: &mut [u32],
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    layout: &Layout,
    scroll_x: i64,
    scroll_y: i64,
    regions: &[PageRegion],
    previews: &[PageRegion],
    cur_scale: f32,
    cur_rotation: u16,
) {
    let (win_y0, win_y1) = visible_doc_span(full_pdf_h, layout.total_height, scroll_y);
    let doc_win_y = layout::doc_window_y(full_pdf_h, layout.total_height, scroll_y) - band_y_off as i64;

    for p in layout.visible_pages(win_y0, win_y1) {
        let page_win_x = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x));
        let page_win_y = clamp_i32(doc_win_y + p.top);
        // Paint the page sheet white first so uncovered edges never flash dark gray during zoom or scroll.
        let px0 = page_win_x.max(doc_x as i32);
        let px1 = (page_win_x.saturating_add(p.width as i32)).min((doc_x + doc_w) as i32);
        let py0 = page_win_y.max(0);
        let py1 = (page_win_y.saturating_add(p.height as i32)).min(band_pdf_h as i32);
        if px0 < px1 && py0 < py1 {
            for row in py0 as usize..py1 as usize {
                let s = row * win_w as usize + px0 as usize;
                let e = row * win_w as usize + px1 as usize;
                if e <= dst.len() {
                    dst[s..e].fill(0x00FF_FFFF);
                }
            }
        }
        let Some(region) = regions
            .iter()
            .find(|r| r.page_index == p.page_index)
            .or_else(|| previews.iter().find(|r| r.page_index == p.page_index))
        else {
            continue;
        };
        if region.rotation == cur_rotation && (region.scale - cur_scale).abs() < 0.001 {
            blit_one_region(dst, win_w, band_pdf_h, page_win_x + region.x as i32, page_win_y + region.y as i32, region);
        } else if region.rotation == cur_rotation {
            render_worker::blit_region_scaled_rgb(
                dst,
                win_w,
                band_pdf_h,
                page_win_x,
                page_win_y,
                region.x,
                region.y,
                region.width,
                region.height,
                &region.rgb,
                region.scale,
                cur_scale,
            );
        }
    }
}

fn error_modal_geom(win_w: u32, win_h: u32, scale: f64) -> (toolbar::RectPx, toolbar::RectPx) {
    let s = |v: f64| (v * scale).round().max(1.0) as u32;
    let pw = s(420.0).min(win_w.saturating_sub(s(24.0)));
    let ph = s(156.0).min(win_h.saturating_sub(s(24.0)));
    let px = win_w.saturating_sub(pw) / 2;
    let py = win_h.saturating_sub(ph) / 2;
    let btn_w = s(86.0);
    let btn_h = s(28.0);
    let pad = s(18.0);
    let ok_r = toolbar::RectPx { x: px + pw - pad - btn_w, y: py + ph - pad - btn_h, w: btn_w, h: btn_h };
    (toolbar::RectPx { x: px, y: py, w: pw, h: ph }, ok_r)
}

fn draw_error_modal(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    msg: &str,
    hover: bool,
    text: Option<&mut text::TextRenderer>,
) {
    let (panel, ok_r) = error_modal_geom(win_w, win_h, scale);
    let s = |v: f64| (v * scale).round().max(1.0) as u32;
    let rad = (8.0 * scale) as f32;
    toolpanel::fill_rounded_rect(buf, win_w, win_h, panel, rad, 0x0066_3333);
    let inner = toolbar::RectPx {
        x: panel.x + 1,
        y: panel.y + 1,
        w: panel.w.saturating_sub(2),
        h: panel.h.saturating_sub(2),
    };
    toolpanel::fill_rounded_rect(buf, win_w, win_h, inner, rad, 0x0024_2424);
    let ok_bg = if hover { 0x004A_7BA7 } else { 0x003D_6A94 };
    toolpanel::fill_rounded_rect(buf, win_w, win_h, ok_r, (4.0 * scale) as f32, ok_bg);
    if let Some(tr) = text {
        let pad = s(18.0);
        let tw = panel.w.saturating_sub(pad * 2);
        tr.draw_text_in_rect(
            buf, win_w, win_h,
            (panel.x + pad) as i32, (panel.y + s(16.0)) as i32, tw, s(24.0),
            "OharaPDF",
            (15.0 * scale) as f32, 0x00F2_8B82, false, true,
        );
        for (i, line) in msg.lines().take(2).enumerate() {
            tr.draw_text_in_rect(
                buf, win_w, win_h,
                (panel.x + pad) as i32, (panel.y + s(48.0) + i as u32 * s(20.0)) as i32, tw, s(20.0),
                line,
                (12.0 * scale) as f32, 0x00EC_ECEC, false, false,
            );
        }
        tr.draw_text_in_rect(
            buf, win_w, win_h,
            ok_r.x as i32, ok_r.y as i32, ok_r.w, ok_r.h,
            "OK", (13.0 * scale) as f32, 0x00FF_FFFF, true, false,
        );
    }
}

fn default_reader_modal_geom(win_w: u32, win_h: u32, scale: f64) -> (toolbar::RectPx, toolbar::RectPx, toolbar::RectPx) {
    let s = |v: f64| (v * scale).round().max(1.0) as u32;
    let pw = s(400.0).min(win_w.saturating_sub(s(24.0)));
    let ph = s(156.0).min(win_h.saturating_sub(s(24.0)));
    let px = win_w.saturating_sub(pw) / 2;
    let py = win_h.saturating_sub(ph) / 2;
    let btn_w = s(86.0);
    let btn_h = s(28.0);
    let pad = s(18.0);
    let gap = s(10.0);
    let by = py + ph - pad - btn_h;
    let no_r = toolbar::RectPx { x: px + pw - pad - btn_w, y: by, w: btn_w, h: btn_h };
    let yes_r = toolbar::RectPx { x: no_r.x.saturating_sub(gap + btn_w), y: by, w: btn_w, h: btn_h };
    (toolbar::RectPx { x: px, y: py, w: pw, h: ph }, yes_r, no_r)
}

fn draw_default_reader_modal(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    hover: Option<bool>,
    text: Option<&mut text::TextRenderer>,
) {
    let (panel, yes_r, no_r) = default_reader_modal_geom(win_w, win_h, scale);
    let s = |v: f64| (v * scale).round().max(1.0) as u32;
    let rad = (8.0 * scale) as f32;
    toolpanel::fill_rounded_rect(buf, win_w, win_h, panel, rad, 0x0048_4848);
    let inner = toolbar::RectPx {
        x: panel.x + 1,
        y: panel.y + 1,
        w: panel.w.saturating_sub(2),
        h: panel.h.saturating_sub(2),
    };
    toolpanel::fill_rounded_rect(buf, win_w, win_h, inner, rad, 0x0024_2424);
    let b_rad = (4.0 * scale) as f32;
    let yes_bg = if hover == Some(true) { 0x004A_7BA7 } else { 0x003D_6A94 };
    let no_bg = if hover == Some(false) { 0x003B_3B3B } else { 0x002F_2F2F };
    toolpanel::fill_rounded_rect(buf, win_w, win_h, yes_r, b_rad, yes_bg);
    toolpanel::fill_rounded_rect(buf, win_w, win_h, no_r, b_rad, no_bg);
    if let Some(tr) = text {
        let pad = s(18.0);
        let tw = panel.w.saturating_sub(pad * 2);
        tr.draw_text_in_rect(
            buf, win_w, win_h,
            (panel.x + pad) as i32, (panel.y + s(18.0)) as i32, tw, s(24.0),
            "Set OharaPDF as default? 😎",
            (15.0 * scale) as f32, 0x00EC_ECEC, false, true,
        );
        tr.draw_text_in_rect(
            buf, win_w, win_h,
            (panel.x + pad) as i32, (panel.y + s(52.0)) as i32, tw, s(22.0),
            "You'll not regret it and bugs are always welcome!",
            (12.5 * scale) as f32, 0x00D0_D0D0, false, false,
        );
        tr.draw_text_in_rect(
            buf, win_w, win_h,
            (panel.x + pad) as i32, (panel.y + s(74.0)) as i32, tw, s(20.0),
            "Opens Windows Settings > Apps > Default apps.",
            (11.5 * scale) as f32, 0x009C_9C9C, false, false,
        );
        tr.draw_text_in_rect(
            buf, win_w, win_h,
            yes_r.x as i32, yes_r.y as i32, yes_r.w, yes_r.h,
            "Yes", (13.0 * scale) as f32, 0x00FF_FFFF, true, false,
        );
        tr.draw_text_in_rect(
            buf, win_w, win_h,
            no_r.x as i32, no_r.y as i32, no_r.w, no_r.h,
            "No", (13.0 * scale) as f32, 0x00EC_ECEC, true, false,
        );
    }
}

fn resize_direction_at(
    x: f64,
    y: f64,
    win_w: u32,
    win_h: u32,
    scale: f64,
) -> Option<winit::window::ResizeDirection> {
    use winit::window::ResizeDirection;
    let b = (6.0 * scale).max(4.0);
    let w = win_w as f64;
    let h = win_h as f64;
    let left = x < b;
    let right = x >= w - b;
    let top = y < b;
    let bottom = y >= h - b;
    match (left, right, top, bottom) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    }
}

fn apply_reading_mode_band(buf: &mut [u32], doc_x: u32, win_w: u32, band_h: u32, mode: lastpos::ReadingMode) {
    if mode == lastpos::ReadingMode::Normal || doc_x >= win_w {
        return;
    }
    for row in 0..band_h as usize {
        let start = row * win_w as usize + doc_x as usize;
        let end = row * win_w as usize + win_w as usize;
        if end > buf.len() {
            break;
        }
        for px in &mut buf[start..end] {
            let r = (*px >> 16) & 0xFF;
            let g = (*px >> 8) & 0xFF;
            let b = *px & 0xFF;
            *px = match mode {
                lastpos::ReadingMode::Dark => ((255 - r) << 16) | ((255 - g) << 8) | (255 - b),
                lastpos::ReadingMode::Sepia => (r << 16) | (((g * 240) / 255) << 8) | ((b * 200) / 255),
                lastpos::ReadingMode::Normal => *px,
            };
        }
    }
}

fn blit_one_region(dst: &mut [u32], win_w: u32, win_h: u32, reg_x: i32, reg_y: i32, reg: &PageRegion) {
    let dst_x0 = reg_x.max(0) as u32;
    let dst_y0 = reg_y.max(0) as u32;
    let dst_x1 = (reg_x + reg.width as i32).min(win_w as i32).max(0) as u32;
    let dst_y1 = (reg_y + reg.height as i32).min(win_h as i32).max(0) as u32;
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return;
    }

    let copy_w = (dst_x1 - dst_x0) as usize;
    let src_x0 = (dst_x0 as i32 - reg_x) as usize;
    for dst_y in dst_y0..dst_y1 {
        let src_y = (dst_y as i32 - reg_y) as usize;
        let src_start = (src_y * reg.width as usize + src_x0) * 3;
        let dst_start = dst_y as usize * win_w as usize + dst_x0 as usize;
        let Some(src_row) = reg.rgb.get(src_start..src_start + copy_w * 3) else {
            break;
        };
        let Some(dst_row) = dst.get_mut(dst_start..dst_start + copy_w) else {
            break;
        };
        for (d, px) in dst_row.iter_mut().zip(src_row.chunks_exact(3)) {
            *d = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
        }
    }
}

fn ensure_scratch_buf(scratch: &mut Vec<u32>, len: usize, fill: u32) -> bool {
    if len == 0 {
        return false;
    }
    if scratch.len() < len && scratch.try_reserve_exact(len - scratch.len()).is_err() {
        return false;
    }
    scratch.resize(len, fill);
    if scratch.capacity() > len.saturating_mul(2) {
        scratch.shrink_to(len);
    }
    scratch[..len].fill(fill);
    true
}

#[allow(clippy::too_many_arguments)]
fn draw_empty_screen_band(
    buf: &mut [u32],
    scratch: &mut Vec<u32>,
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    scale: f64,
    recent_files: &[PathBuf],
    hover_idx: Option<usize>,
    err_msg: Option<&str>,
    mut text: Option<&mut TextRenderer>,
) {
    let Some(tr) = text.as_deref_mut() else { return };
    if full_pdf_h == 0 || band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let (hint_r, hdr_r, cards) = recent::compute_empty_layout(doc_x, doc_w, full_pdf_h, scale, recent_files);
    let hint = err_msg.unwrap_or("Drag a PDF, text or picture here");
    let hint_col = if err_msg.is_some() { 0x00F2_9E9E } else { EMPTY_TEXT_COLOR };
    let font_px = FONT_SIZE_PX * scale as f32;
    draw_band_label(buf, scratch, win_w, band_y_off, band_pdf_h, hint_r, font_px, hint, hint_col, true, tr);
    if cards.is_empty() {
        return;
    }
    let hdr_px = (12.0 * scale) as f32;
    draw_band_label(buf, scratch, win_w, band_y_off, band_pdf_h, hdr_r, hdr_px, "Recent files", 0x00A0_A0A0, false, tr);
    let small_px = (11.5 * scale) as f32;
    let pad = (8.0 * scale).round() as u32;
    for card in &cards {
        let r = card.rect;
        let top = r.y as i32 - band_y_off;
        if top + r.h as i32 <= 0 || top >= band_pdf_h as i32 {
            continue;
        }
        let bg = if hover_idx == Some(card.index) { 0x0038_3838 } else { BG_COLOR };
        let len = r.w as usize * r.h as usize;
        if !ensure_scratch_buf(scratch, len, bg) {
            continue;
        }
        let tmp = &mut scratch[..len];
        let name_w = (r.w / 2).max(60).min(r.w.saturating_sub(pad * 2));
        tr.draw_text_in_rect(tmp, r.w, r.h, pad as i32, 0, name_w, r.h, &card.name, font_px, 0x00E6_E6E6, false, false);
        let fx = pad + name_w + pad;
        let fw = r.w.saturating_sub(fx + pad);
        if fw > 20 && !card.folder.is_empty() {
            tr.draw_text_in_rect(tmp, r.w, r.h, fx as i32, 0, fw, r.h, &card.folder, small_px, 0x0096_9696, false, false);
        }
        blit_card_band(buf, win_w, band_y_off, band_pdf_h, r, tmp);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_band_label(
    buf: &mut [u32],
    scratch: &mut Vec<u32>,
    win_w: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    r: RectPx,
    px: f32,
    msg: &str,
    color: u32,
    center: bool,
    tr: &mut TextRenderer,
) {
    let ry = r.y as i32 - band_y_off;
    if ry + r.h as i32 <= 0 || ry >= band_pdf_h as i32 || r.w == 0 || r.h == 0 {
        return;
    }
    let len = r.w as usize * r.h as usize;
    if !ensure_scratch_buf(scratch, len, BG_COLOR) {
        return;
    }
    let tmp = &mut scratch[..len];
    tr.draw_text_in_rect(tmp, r.w, r.h, 0, 0, r.w, r.h, msg, px, color, center, false);
    blit_card_band(buf, win_w, band_y_off, band_pdf_h, r, tmp);
}

fn blit_card_band(buf: &mut [u32], win_w: u32, band_y_off: i32, band_pdf_h: u32, r: RectPx, tmp: &[u32]) {
    let ry = r.y as i32 - band_y_off;
    let dy0 = ry.max(0) as u32;
    let dy1 = (ry + r.h as i32).min(band_pdf_h as i32) as u32;
    for dy in dy0..dy1 {
        let sy = (dy as i32 - ry) as usize;
        let dst_off = dy as usize * win_w as usize + r.x as usize;
        let src_off = sy * r.w as usize;
        let row_w = r.w as usize;
        if dst_off + row_w <= buf.len() && src_off + row_w <= tmp.len() {
            buf[dst_off..dst_off + row_w].copy_from_slice(&tmp[src_off..src_off + row_w]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_empty_hint_band(
    buf: &mut [u32],
    scratch: &mut Vec<u32>,
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    scale: f64,
    msg: &str,
    text: Option<&mut TextRenderer>,
) {
    let Some(tr) = text else { return };
    if full_pdf_h == 0 || band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let font_px = FONT_SIZE_PX * scale as f32;
    let hint_h = (font_px * 2.0).ceil().max(24.0) as u32;
    let hint_w = doc_w.min((380.0 * scale).ceil() as u32);
    let hint_x = doc_x as i32 + ((doc_w - hint_w) / 2) as i32;
    let hint_y = ((full_pdf_h as i32 - hint_h as i32) / 2) - band_y_off;
    if hint_y + hint_h as i32 <= 0 || hint_y >= band_pdf_h as i32 {
        return;
    }
    let len = (hint_w as usize) * (hint_h as usize);
    if !ensure_scratch_buf(scratch, len, BG_COLOR) {
        return;
    }
    let tmp = &mut scratch[..len];
    tr.draw_text_in_rect(tmp, hint_w, hint_h, 0, 0, hint_w, hint_h, msg, font_px, EMPTY_TEXT_COLOR, true, false);
    let dy0 = hint_y.max(0) as u32;
    let dy1 = (hint_y + hint_h as i32).min(band_pdf_h as i32) as u32;
    for dy in dy0..dy1 {
        let sy = (dy as i32 - hint_y) as usize;
        let dst_off = dy as usize * win_w as usize + hint_x as usize;
        let src_off = sy * hint_w as usize;
        buf[dst_off..dst_off + hint_w as usize].copy_from_slice(&tmp[src_off..src_off + hint_w as usize]);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_preparing_banner_band(
    buf: &mut [u32],
    scratch: &mut Vec<u32>,
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    scale: f64,
    msg: &str,
    text: Option<&mut TextRenderer>,
) {
    let Some(tr) = text else { return };
    if band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let font_px = FONT_SIZE_PX * scale as f32;
    let bh = (32.0 * scale).ceil() as u32;
    let bw = doc_w.min((360.0 * scale).ceil() as u32);
    let bx = doc_x as i32 + ((doc_w - bw) / 2) as i32;
    let by = (16.0 * scale).round() as i32 - band_y_off;
    if by + bh as i32 <= 0 || by >= band_pdf_h as i32 {
        return;
    }
    let len = (bw as usize) * (bh as usize);
    if !ensure_scratch_buf(scratch, len, 0x002B_2B2Bu32) {
        return;
    }
    let tmp = &mut scratch[..len];
    tr.draw_text_in_rect(tmp, bw, bh, 0, 0, bw, bh, msg, font_px, 0x00E6_E6E6, true, false);
    let dy0 = by.max(0) as u32;
    let dy1 = (by + bh as i32).min(band_pdf_h as i32) as u32;
    for dy in dy0..dy1 {
        let sy = (dy as i32 - by) as usize;
        let dst_off = dy as usize * win_w as usize + bx as usize;
        let src_off = sy * bw as usize;
        buf[dst_off..dst_off + bw as usize].copy_from_slice(&tmp[src_off..src_off + bw as usize]);
    }
}

fn env_scale_override() -> Option<f64> {
    static SCALE_OVERRIDE: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *SCALE_OVERRIDE.get_or_init(|| {
        env::var("PDF_SPIKE_SCALE")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|&s| (0.5..=4.0).contains(&s))
    })
}

fn effective_scale(window: &Window) -> f64 {
    env_scale_override().unwrap_or_else(|| window.scale_factor())
}

fn render_scale(zoom_percent: u32, window: &Window) -> f32 {
    render_scale_for(zoom_percent, effective_scale(window))
}

fn render_scale_for(zoom_percent: u32, ui_scale: f64) -> f32 {
    (zoom_percent as f32 / 100.0) * (96.0 / 72.0) * ui_scale as f32
}

fn should_open_text_async(path: &Path) -> bool {
    let Ok((head, len)) = text_file::read_file_head(path) else {
        return false;
    };
    if text_file::has_pdf_header(&head) || image_doc::detect_image_format(&head, None).is_some() {
        return false;
    }
    if zip_read::is_epub_file(&head, path) || mobi_doc::is_mobi_path(path) {
        return true;
    }
    if len > text_file::MAX_TEXT_FILE_BYTES {
        return false;
    }
    (text_file::is_text_path(path) || markdown::is_markdown_path(path))
        && (len >= 1_000_000 || (len >= 200_000 && !head.is_ascii()))
}

fn open_viewer_doc(path: &Path, saved_settings: Option<TextViewSettings>) -> Result<Box<dyn Document>, String> {
    let (head, _len) = text_file::read_file_head(path)?;
    if text_file::has_pdf_header(&head) {
        return open_hayro_doc(path);
    }
    if image_doc::detect_image_format(&head, None).is_some() {
        return Ok(Box::new(ImageDocument::open(path)?));
    }
    if heic_doc::has_heic_header(&head) || heic_doc::is_heic_path(path) {
        return Ok(Box::new(heic_doc::HeicDocument::open(path)?));
    }
    if xps_doc::is_xps_path(path) {
        return Ok(Box::new(xps_doc::XpsDocument::open(path)?));
    }
    if mobi_doc::is_mobi_path(path) {
        let settings = saved_settings.unwrap_or_else(TextViewSettings::epub_default);
        return mobi_doc::open_mobi(path, settings).map(|d| d as Box<dyn Document>);
    }
    if jxl_doc::has_jxl_header(&head) || jxl_doc::is_jxl_path(path) {
        return Ok(Box::new(jxl_doc::JxlDocument::open(path)?));
    }
    if cbz_doc::is_cbz_path(path) {
        return Ok(Box::new(cbz_doc::CbzDocument::open(path)?));
    }
    if zip_read::is_epub_file(&head, path) {
        let settings = saved_settings.unwrap_or_else(TextViewSettings::epub_default);
        return Ok(Box::new(EpubDocument::open(path, settings)?));
    }
    if markdown::is_markdown_path(path) {
        let settings = saved_settings.unwrap_or_else(TextViewSettings::markdown_default);
        return Ok(Box::new(FlowDocument::open_markdown(path, settings)?));
    }
    if text_file::is_text_path(path) {
        let settings = saved_settings.unwrap_or_else(TextViewSettings::plain_text_default);
        return Ok(Box::new(FlowDocument::open_text(path, settings)?));
    }
    if image_doc::is_picture_path(path) {
        Ok(Box::new(ImageDocument::open(path)?))
    } else {
        open_hayro_doc(path)
    }
}

fn open_hayro_doc(path: &Path) -> Result<Box<dyn Document>, String> {
    Ok(Box::new(HayroDocument::open(path)?))
}

struct TempFileGuard(PathBuf, bool);

impl TempFileGuard {
    fn disarm(&mut self) {
        self.1 = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.1 {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn check_readonly_target(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    meta.permissions().readonly().then(|| {
        format!("'{}' is read-only and cannot be overwritten.", path.file_name().and_then(|n| n.to_str()).unwrap_or("file"))
    })
}

fn create_temp_guard(dest: &Path) -> Option<TempFileGuard> {
    let dir = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("pdf");
    let pid = process::id();
    for attempt in 0..32u32 {
        let tmp = dir.join(format!(".{stem}.pdf_spike.{pid}.{attempt}.tmp"));
        if !tmp.exists() {
            return Some(TempFileGuard(tmp, true));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn run_search_worker(
    factory: SearchDocFactory,
    query: String,
    case_sensitive: bool,
    start_page: usize,
    page_count: usize,
    tab_id: u64,
    search_id: u64,
    cancel: Arc<AtomicBool>,
    proxy: EventLoopProxy<AppEvent>,
) {
    let finished_proxy = proxy.clone();
    let res = crash::guard_call(|| {
        let Ok(doc) = factory() else {
            return;
        };
        let mut any_text = false;
        for off in 0..page_count {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let page = (start_page + off) % page_count;
            if let Ok(text) = doc.page_text(page) {
                if !any_text && text.chars.iter().any(|c| !c.ch.is_whitespace()) {
                    any_text = true;
                }
                let found = search::find_matches(&text, &query, case_sensitive);
                drop(text);
                if !found.is_empty() {
                    let boxes: Vec<Vec<TextBox>> = found.into_iter().map(|m| m.boxes).collect();
                    if proxy.send_event(AppEvent::Search(SearchEvent::PageBatch {
                        tab_id,
                        search_id,
                        page,
                        matches: boxes,
                    })).is_err() {
                        return;
                    }
                }
            }
        }
        let _ = proxy.send_event(AppEvent::Search(SearchEvent::Finished { tab_id, search_id, any_text }));
    });
    if res.is_err() && !cancel.load(Ordering::Relaxed) {
        let _ = finished_proxy.send_event(AppEvent::Search(SearchEvent::Finished {
            tab_id,
            search_id,
            any_text: true,
        }));
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn blend_annotations(
    dst: &mut [u32],
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    layout: &Layout,
    scroll_x: i64,
    scroll_y: i64,
    page_sizes: &[(f32, f32)],
    rotation: u16,
    scale: f32,
    ui_scale: f64,
    annots: &[Annotation],
    selected: Option<u64>,
) {
    if annots.is_empty() || band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let (win_y0, win_y1) = visible_doc_span(full_pdf_h, layout.total_height, scroll_y);
    let doc_win_y = layout::doc_window_y(full_pdf_h, layout.total_height, scroll_y) - band_y_off as i64;
    let thick = (scale * 1.2).round().max(1.0) as i32;

    for p in layout.visible_pages(win_y0, win_y1) {
        let Some(&(bw, bh)) = page_sizes.get(p.page_index) else { continue };
        let px = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x));
        let py = clamp_i32(doc_win_y + p.top);
        for a in annots.iter().filter(|a| a.page == p.page_index && a.state != AnnotState::Deleted) {
            draw_annotation(dst, win_w, band_pdf_h, px, py, bw, bh, rotation, scale, ui_scale, thick, a, selected == Some(a.id));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_active_ink(
    dst: &mut [u32],
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    layout: &Layout,
    scroll_x: i64,
    scroll_y: i64,
    page_sizes: &[(f32, f32)],
    rotation: u16,
    scale: f32,
    page_strokes: &BTreeMap<usize, Vec<Vec<(f32, f32)>>>,
    thickness: f32,
    color: Color,
    is_highlighter: bool,
) {
    if page_strokes.is_empty() || band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let (win_y0, win_y1) = visible_doc_span(full_pdf_h, layout.total_height, scroll_y);
    let doc_win_y = layout::doc_window_y(full_pdf_h, layout.total_height, scroll_y) - band_y_off as i64;
    for p in layout.visible_pages(win_y0, win_y1) {
        let Some(strokes) = page_strokes.get(&p.page_index) else { continue };
        let Some(&(bw, bh)) = page_sizes.get(p.page_index) else { continue };
        let px = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x));
        let py = clamp_i32(doc_win_y + p.top);
        ink::draw_ink_strokes(dst, win_w, band_pdf_h, px, py, bw, bh, rotation, scale, strokes, thickness, color, is_highlighter);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_annotation(
    dst: &mut [u32],
    win_w: u32,
    pdf_h: u32,
    page_x: i32,
    page_y: i32,
    bw: f32,
    bh: f32,
    rotation: u16,
    scale: f32,
    ui_scale: f64,
    _thick: i32,
    annot: &Annotation,
    is_selected: bool,
) {
    if annot.kind == AnnotKind::Note {
        draw_note_icon(dst, win_w, pdf_h, page_x, page_y, bw, bh, rotation, scale, ui_scale, annot, is_selected);
        return;
    }
    if annot.kind == AnnotKind::TextBox {
        draw_textbox_annot(dst, win_w, pdf_h, page_x, page_y, bw, bh, rotation, scale, annot, is_selected);
        return;
    }
    if annot.kind == AnnotKind::Ink {
        ink::draw_ink_strokes(dst, win_w, pdf_h, page_x, page_y, bw, bh, rotation, scale, &annot.strokes, annot.thickness, annot.color, annot.is_highlighter);
        if is_selected {
            if let Some(bx) = ink::strokes_bounds_expanded(&annot.strokes, annot.thickness * 0.5) {
                let (rx, ry, rw, rh) = find::rotated_match_rect(bw, bh, bx, rotation, scale);
                stroke_rect(dst, win_w, pdf_h, page_x + rx, page_y + ry, rw, rh, 0x001E_90FF);
            }
        }
        return;
    }
    let thick = (scale * annot.thickness.max(0.5)).round().max(1.0) as i32;
    let col_u32 = annot.color.to_rgb_u32();
    for &q in &annot.quads {
        let (rx, ry, rw, rh) = find::rotated_match_rect(bw, bh, q, rotation, scale);
        match annot.kind {
            AnnotKind::Highlight => {
                blend_multiply_rect(dst, win_w, pdf_h, page_x + rx, page_y + ry, rw, rh, annot.color);
            }
            AnnotKind::Underline => {
                let y = q.y + q.height - (q.height * 0.1).min(0.6);
                let (p0, p1) = annot_span_px(bw, bh, q.x, q.x + q.width, y, rotation, scale);
                draw_segment_thick(dst, win_w, pdf_h, page_x + p0.0.round() as i32, page_y + p0.1.round() as i32, page_x + p1.0.round() as i32, page_y + p1.1.round() as i32, thick, col_u32);
            }
            AnnotKind::StrikeOut => {
                let y = q.y + q.height * 0.5;
                let (p0, p1) = annot_span_px(bw, bh, q.x, q.x + q.width, y, rotation, scale);
                draw_segment_thick(dst, win_w, pdf_h, page_x + p0.0.round() as i32, page_y + p0.1.round() as i32, page_x + p1.0.round() as i32, page_y + p1.1.round() as i32, thick, col_u32);
            }
            AnnotKind::Squiggly => {
                let y = q.y + q.height - (q.height * 0.15).min(1.0);
                let (p0, p1) = annot_span_px(bw, bh, q.x, q.x + q.width, y, rotation, scale);
                draw_annot_squiggle(dst, win_w, pdf_h, page_x as f64 + p0.0, page_y as f64 + p0.1, page_x as f64 + p1.0, page_y as f64 + p1.1, scale, thick, col_u32);
            }
            AnnotKind::Ink | AnnotKind::Note | AnnotKind::TextBox => {}
        }
        if is_selected {
            stroke_rect(dst, win_w, pdf_h, page_x + rx, page_y + ry, rw, rh, 0x001E_90FF);
        }
    }
}

pub(crate) fn measure_textbox_height_pt(text: &str, box_w_pt: f32, font_pt: f32) -> f32 {
    if text.is_empty() {
        return annot::MIN_TEXTBOX_H_PT;
    }
    let inner_w = (box_w_pt - annot::TEXTBOX_PADDING_PT * 2.0).max(8.0);
    let mut style = dwrite_text::TextRunStyle::body(font_pt.clamp(6.0, 72.0));
    style.font_family = "Segoe UI";
    let runs = [dwrite_text::StyledTextRun { text, style }];
    let lines = dwrite_text::measure_styled_block(&runs, inner_w, true, true, dwrite_text::TextHAlign::Left, 1.25)
        .unwrap_or_default();
    let h: f32 = lines.iter().map(|l| l.height_pt).sum();
    (h + annot::TEXTBOX_PADDING_PT * 2.0).max(annot::MIN_TEXTBOX_H_PT)
}

#[allow(clippy::too_many_arguments)]
fn draw_textbox_annot(
    dst: &mut [u32],
    win_w: u32,
    pdf_h: u32,
    page_x: i32,
    page_y: i32,
    bw: f32,
    bh: f32,
    rotation: u16,
    scale: f32,
    annot: &Annotation,
    is_selected: bool,
) {
    let tb = TextBox { x: annot.note_pos.0, y: annot.note_pos.1, width: annot.box_size.0, height: annot.box_size.1 };
    let (rx, ry, rw, rh) = find::rotated_match_rect(bw, bh, tb, rotation, scale);
    let sx = page_x + rx;
    let sy = page_y + ry;
    if !annot.no_fill && rw > 0 && rh > 0 {
        let x0 = sx.max(0);
        let y0 = sy.max(0);
        let x1 = (sx + rw as i32).min(win_w as i32);
        let y1 = (sy + rh as i32).min(pdf_h as i32);
        if x1 > x0 && y1 > y0 {
            toolpanel::fill_rounded_rect(
                dst,
                win_w,
                pdf_h,
                RectPx { x: x0 as u32, y: y0 as u32, w: (x1 - x0) as u32, h: (y1 - y0) as u32 },
                0.0,
                annot.color.to_rgb_u32(),
            );
        }
    }
    if !annot.no_border {
        let bc = if annot.no_fill {
            Color::rgb(100, 100, 100)
        } else {
            Color::rgb(annot.color.r / 2, annot.color.g / 2, annot.color.b / 2)
        };
        stroke_rect(dst, win_w, pdf_h, sx, sy, rw, rh, bc.to_rgb_u32());
    }
    if !annot.note_text.is_empty() && rw > 2 && rh > 2 {
        let (uw, uh) = ((annot.box_size.0 * scale).round() as u32, (annot.box_size.1 * scale).round() as u32);
        let pad = annot::TEXTBOX_PADDING_PT;
        let mut style = dwrite_text::TextRunStyle::body(annot.font_size.clamp(6.0, 72.0));
        style.font_family = "Segoe UI";
        style.color = annot.text_color.to_rgb_u32();
        let mut blk = dwrite_text::DrawBlock::plain(
            pad,
            pad,
            (annot.box_size.0 - pad * 2.0).max(4.0),
            true,
            1.25,
            vec![dwrite_text::StyledTextRun { text: &annot.note_text, style }],
        );
        let bg = if annot.no_fill { 0x00FF_FFFF } else { annot.color.to_rgb_u32() };
        blk.bg_rect = Some((0.0, 0.0, annot.box_size.0, annot.box_size.1, bg));
        if let Ok(bmp) = dwrite_text::render_blocks_region(&[blk], scale, 0, 0, uw.max(1).min(4096), uh.max(1).min(4096)) {
            blit_rotated_textbox_bmp(dst, win_w, pdf_h, sx, sy, rw as i32, rh as i32, rotation, &bmp, annot.no_fill);
        }
    }
    if is_selected {
        stroke_rect(dst, win_w, pdf_h, sx, sy, rw, rh, 0x001E_90FF);
        let (rwi, rhi) = (rw as i32, rh as i32);
        let hs = 5i32;
        for (hx, hy) in [(sx, sy), (sx + rwi - hs, sy), (sx, sy + rhi - hs), (sx + rwi - hs, sy + rhi - hs)] {
            if hx >= 0 && hy >= 0 {
                toolpanel::fill_rounded_rect(dst, win_w, pdf_h, RectPx { x: hx as u32, y: hy as u32, w: hs as u32, h: hs as u32 }, 0.0, 0x001E_90FF);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_rotated_textbox_bmp(
    dst: &mut [u32],
    win_w: u32,
    pdf_h: u32,
    sx: i32,
    sy: i32,
    rw: i32,
    rh: i32,
    rotation: u16,
    bmp: &document::Bitmap,
    transparent_white: bool,
) {
    let bw = bmp.width as i32;
    let bh = bmp.height as i32;
    for dy in 0..rh {
        let py = sy + dy;
        if py < 0 || py >= pdf_h as i32 {
            continue;
        }
        for dx in 0..rw {
            let px = sx + dx;
            if px < 0 || px >= win_w as i32 {
                continue;
            }
            let (ux, uy) = match rotation % 360 {
                90 => (dy, bw - 1 - dx),
                180 => (bw - 1 - dx, bh - 1 - dy),
                270 => (bh - 1 - dy, dx),
                _ => (dx, dy),
            };
            if ux < 0 || uy < 0 || ux >= bw || uy >= bh {
                continue;
            }
            let si = ((uy as usize) * bmp.width as usize + (ux as usize)) * 4;
            if si + 2 >= bmp.pixels.len() {
                continue;
            }
            let (r, g, b) = (bmp.pixels[si], bmp.pixels[si + 1], bmp.pixels[si + 2]);
            if transparent_white && r >= 250 && g >= 250 && b >= 250 {
                continue;
            }
            dst[py as usize * win_w as usize + px as usize] = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_note_icon(
    dst: &mut [u32],
    win_w: u32,
    pdf_h: u32,
    page_x: i32,
    page_y: i32,
    bw: f32,
    bh: f32,
    rotation: u16,
    pdf_scale: f32,
    ui_scale: f64,
    annot: &Annotation,
    is_selected: bool,
) {
    let (ax, ay, sz) = annot::note_icon_screen_box(page_x, page_y, bw, bh, rotation, pdf_scale, ui_scale, annot.note_pos, annot.note_size);
    if ax + sz as i32 <= 0 || ay + sz as i32 <= 0 || ax >= win_w as i32 || ay >= pdf_h as i32 {
        return;
    }
    let fill = annot.color.to_rgb_u32();
    let fold_col = Color::rgb((annot.color.r as u16 * 3 / 4) as u8, (annot.color.g as u16 * 3 / 4) as u8, (annot.color.b as u16 * 3 / 4) as u8).to_rgb_u32();
    let border = 0x0028_2828u32;
    let line_col = 0x0036_3636u32;
    let s = sz as i32;
    let fold = (s * 3 / 10).max(5);
    let rad = (s / 6).max(2);
    for dy in 0..s {
        let py = ay + dy;
        if py < 0 || py >= pdf_h as i32 {
            continue;
        }
        let max_dx = if dy < fold { s - fold + dy } else { s - 1 };
        for dx in 0..=max_dx {
            let px = ax + dx;
            if px < 0 || px >= win_w as i32 || !in_note_corner(dx, dy, s, rad) {
                continue;
            }
            let on_edge = dx == 0 || dy == 0 || dy == s - 1 || dx == max_dx || (dy < fold && dx >= s - fold && (dx == s - fold || dy == fold - 1));
            let col = if on_edge { border } else if dy < fold && dx > s - fold { fold_col } else { fill };
            dst[py as usize * win_w as usize + px as usize] = col;
        }
    }
    let lx0 = ax + (s / 5).max(3);
    let lx1 = ax + (s * 4 / 5);
    let lx2 = ax + (s * 3 / 5);
    let ly1 = ay + (s * 11 / 20);
    let ly2 = ay + (s * 15 / 20);
    draw_segment_thick(dst, win_w, pdf_h, lx0, ly1, lx1, ly1, 1.max(s / 14), line_col);
    draw_segment_thick(dst, win_w, pdf_h, lx0, ly2, lx2, ly2, 1.max(s / 14), line_col);
    if is_selected {
        stroke_rect(dst, win_w, pdf_h, ax - 1, ay - 1, sz + 2, sz + 2, 0x001E_90FF);
    }
}

fn in_note_corner(dx: i32, dy: i32, s: i32, rad: i32) -> bool {
    let cx = if dx < rad { rad - dx } else if dx >= s - rad { dx - (s - 1 - rad) } else { 0 };
    let cy = if dy < rad { rad - dy } else if dy >= s - rad { dy - (s - 1 - rad) } else { 0 };
    cx == 0 || cy == 0 || cx * cx + cy * cy <= rad * rad
}

fn annot_span_px(bw: f32, bh: f32, x0: f32, x1: f32, y: f32, rot: u16, scale: f32) -> ((f64, f64), (f64, f64)) {
    let p0 = document::rotate_point(bw as f64, bh as f64, x0 as f64, y as f64, rot);
    let p1 = document::rotate_point(bw as f64, bh as f64, x1 as f64, y as f64, rot);
    ((p0.0 * scale as f64, p0.1 * scale as f64), (p1.0 * scale as f64, p1.1 * scale as f64))
}

#[allow(clippy::too_many_arguments)]
fn draw_annot_squiggle(
    dst: &mut [u32],
    win_w: u32,
    pdf_h: u32,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    scale: f32,
    thick: i32,
    col: u32,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;
    let amp = (scale * 1.4).round().max(1.0) as i32;
    let step = (scale * 3.0).round().max(2.0) as i32;
    let pts = annot::squiggle_vertices(len.round() as i32, amp, step);
    for pair in pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let ax = (x0 + ux * a.0 as f64 + nx * a.1 as f64).round() as i32;
        let ay = (y0 + uy * a.0 as f64 + ny * a.1 as f64).round() as i32;
        let bx = (x0 + ux * b.0 as f64 + nx * b.1 as f64).round() as i32;
        let by = (y0 + uy * b.0 as f64 + ny * b.1 as f64).round() as i32;
        draw_segment_thick(dst, win_w, pdf_h, ax, ay, bx, by, thick, col);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_segment_thick(dst: &mut [u32], w: u32, h: u32, x0: i32, y0: i32, x1: i32, y1: i32, thick: i32, col: u32) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    let r0 = -(thick / 2);
    let r1 = r0 + thick;
    for i in 0..=steps {
        let px = x0 + (x1 - x0) * i / steps;
        let py = y0 + (y1 - y0) * i / steps;
        for dy in r0..r1 {
            for dx in r0..r1 {
                let xx = px + dx;
                let yy = py + dy;
                if xx >= 0 && (xx as u32) < w && yy >= 0 && (yy as u32) < h {
                    dst[yy as usize * w as usize + xx as usize] = col;
                }
            }
        }
    }
}

fn clip_rect_bounds(win_w: u32, win_h: u32, x: i32, y: i32, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    let x0 = (x as i64).clamp(0, win_w as i64) as u32;
    let y0 = (y as i64).clamp(0, win_h as i64) as u32;
    let x1 = (x as i64 + w as i64).clamp(0, win_w as i64) as u32;
    let y1 = (y as i64 + h as i64).clamp(0, win_h as i64) as u32;
    (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
}

#[allow(clippy::too_many_arguments)]
fn blend_multiply_rect(dst: &mut [u32], win_w: u32, win_h: u32, x: i32, y: i32, w: u32, h: u32, col: Color) {
    let Some((x0, y0, x1, y1)) = clip_rect_bounds(win_w, win_h, x, y, w, h) else {
        return;
    };
    let (cr, cg, cb) = (col.r as u32, col.g as u32, col.b as u32);
    for row in y0..y1 {
        let start = row as usize * win_w as usize + x0 as usize;
        let end = row as usize * win_w as usize + x1 as usize;
        if end > dst.len() {
            break;
        }
        for px in &mut dst[start..end] {
            let dr = (*px >> 16) & 0xFF;
            let dg = (*px >> 8) & 0xFF;
            let db = *px & 0xFF;
            *px = (((dr * cr) / 255) << 16) | (((dg * cg) / 255) << 8) | ((db * cb) / 255);
        }
    }
}

fn stroke_rect(dst: &mut [u32], win_w: u32, win_h: u32, x: i32, y: i32, w: u32, h: u32, col: u32) {
    if w == 0 || h == 0 {
        return;
    }
    let x1 = x + w as i32 - 1;
    let y1 = y + h as i32 - 1;
    draw_segment_thick(dst, win_w, win_h, x, y, x1, y, 1, col);
    draw_segment_thick(dst, win_w, win_h, x, y1, x1, y1, 1, col);
    draw_segment_thick(dst, win_w, win_h, x, y, x, y1, 1, col);
    draw_segment_thick(dst, win_w, win_h, x1, y, x1, y1, 1, col);
}

#[allow(clippy::too_many_arguments)]
fn blend_selection_highlights(
    dst: &mut [u32],
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    layout: &Layout,
    scroll_x: i64,
    scroll_y: i64,
    page_sizes: &[(f32, f32)],
    rotation: u16,
    scale: f32,
    page_texts: &BTreeMap<usize, PageText>,
    sel: TextSelection,
) {
    if band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let (win_y0, win_y1) = visible_doc_span(full_pdf_h, layout.total_height, scroll_y);
    let doc_win_y = layout::doc_window_y(full_pdf_h, layout.total_height, scroll_y) - band_y_off as i64;
    for p in layout.visible_pages(win_y0, win_y1) {
        let Some(pt) = page_texts.get(&p.page_index) else { continue };
        let Some(&(bw, bh)) = page_sizes.get(p.page_index) else { continue };
        let page_win_x = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x));
        let page_win_y = clamp_i32(doc_win_y + p.top);
        for bx in selection::selection_boxes(pt, p.page_index, sel) {
            let (rx, ry, rw, rh) = find::rotated_match_rect(bw, bh, bx, rotation, scale);
            blend_rect(dst, win_w, band_pdf_h, page_win_x + rx, page_win_y + ry, rw, rh, 66, 133, 244, 95);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_highlights(
    dst: &mut [u32],
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    layout: &Layout,
    scroll_x: i64,
    scroll_y: i64,
    page_sizes: &[(f32, f32)],
    rotation: u16,
    scale: f32,
    find: &TabFindState,
) {
    if find.matches.is_empty() || band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let (win_y0, win_y1) = visible_doc_span(full_pdf_h, layout.total_height, scroll_y);
    let doc_win_y = layout::doc_window_y(full_pdf_h, layout.total_height, scroll_y) - band_y_off as i64;

    for p in layout.visible_pages(win_y0, win_y1) {
        let Some(&(bw, bh)) = page_sizes.get(p.page_index) else { continue };
        let page_win_x = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x));
        let page_win_y = clamp_i32(doc_win_y + p.top);
        let first = find.matches.partition_point(|m| m.page < p.page_index);
        for (idx, m) in find.matches.iter().enumerate().skip(first) {
            if m.page != p.page_index {
                break;
            }
            let is_cur = find.current == Some(idx);
            let (r, g, b, a) = if is_cur { (255, 140, 0, 130) } else { (255, 235, 59, 95) };
            for &bx in &m.boxes {
                let (rx, ry, rw, rh) = find::rotated_match_rect(bw, bh, bx, rotation, scale);
                blend_rect(dst, win_w, band_pdf_h, page_win_x + rx, page_win_y + ry, rw, rh, r, g, b, a);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bookmark_ribbons(
    dst: &mut [u32],
    win_w: u32,
    doc_x: u32,
    doc_w: u32,
    full_pdf_h: u32,
    band_y_off: i32,
    band_pdf_h: u32,
    layout: &Layout,
    scroll_x: i64,
    scroll_y: i64,
    bookmarks: &[bookmarks::Bookmark],
    scale: f64,
) {
    if bookmarks.is_empty() || band_pdf_h == 0 || doc_w == 0 {
        return;
    }
    let (win_y0, win_y1) = visible_doc_span(full_pdf_h, layout.total_height, scroll_y);
    let doc_win_y = layout::doc_window_y(full_pdf_h, layout.total_height, scroll_y) - band_y_off as i64;
    for p in layout.visible_pages(win_y0, win_y1) {
        if !bookmarks.iter().any(|b| b.page == p.page_index) {
            continue;
        }
        let px = clamp_i32(doc_x as i64 + layout::doc_item_window_x(doc_w, layout.max_width, p.left, scroll_x));
        let py = clamp_i32(doc_win_y + p.top);
        sidebar::draw_bookmark_ribbon(dst, win_w, band_pdf_h, px, py, p.width, p.height, doc_x, 0, scale);
    }
}

#[allow(clippy::too_many_arguments)]
fn blend_rect(dst: &mut [u32], win_w: u32, win_h: u32, x: i32, y: i32, w: u32, h: u32, r: u32, g: u32, b: u32, a: u32) {
    let Some((x0, y0, x1, y1)) = clip_rect_bounds(win_w, win_h, x, y, w, h) else {
        return;
    };
    let inv = 255 - a;
    for row in y0..y1 {
        let start = row as usize * win_w as usize + x0 as usize;
        let end = row as usize * win_w as usize + x1 as usize;
        if end > dst.len() {
            break;
        }
        for px in &mut dst[start..end] {
            let dr = (*px >> 16) & 0xFF;
            let dg = (*px >> 8) & 0xFF;
            let db = *px & 0xFF;
            let nr = (dr * inv + r * a) / 255;
            let ng = (dg * inv + g * a) / 255;
            let nb = (db * inv + b * a) / 255;
            *px = (nr << 16) | (ng << 8) | nb;
        }
    }
}

fn run_cli_mode(args: &[String]) -> Option<i32> {
    match args.first().map(String::as_str) {
        Some("--dump-text") => Some(cmd_dump_text(args)),
        Some("--find") => Some(cmd_find(args)),
        Some("--shot") => Some(cmd_shot(args)),
        _ => None,
    }
}

fn cmd_shot(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("Usage: pdf_spike --shot <out.png> [--size WxH] [--shot-ui mode] <files...>");
        return 1;
    }
    let out_path = PathBuf::from(&args[1]);
    let (mut ww, mut wh) = (1280u32, 800u32);
    let mut ui_mode: Option<String> = None;
    let mut files: Vec<PathBuf> = Vec::new();
    let mut i = 2usize;
    while i < args.len() {
        if args[i] == "--size" && i + 1 < args.len() {
            if let Some((w_s, h_s)) = args[i + 1].split_once('x') {
                if let (Ok(w), Ok(h)) = (w_s.parse::<u32>(), h_s.parse::<u32>()) {
                    ww = w.clamp(320, 4096);
                    wh = h.clamp(240, 4096);
                }
            }
            i += 2;
        } else if args[i] == "--shot-ui" && i + 1 < args.len() {
            ui_mode = Some(args[i + 1].clone());
            i += 2;
        } else {
            files.push(PathBuf::from(&args[i]));
            i += 1;
        }
    }

    let scale = env_scale_override().unwrap_or(1.0);
    let mut tabs = TabList::new(open_viewer_doc);
    for f in &files {
        if let Err(err) = tabs.open_file(f) {
            eprintln!("Shot open error '{}': {err}", f.display());
            return 1;
        }
    }
    let Ok(event_loop) = EventLoop::<AppEvent>::with_user_event().build() else {
        return 1;
    };
    let proxy = event_loop.create_proxy();
    let text = TextRenderer::load().ok();
    let mut app = ViewerApp::new(tabs, text, proxy, None, lastpos::Prefs::default(), Instant::now());
    app.rebuild_layout_for(scale);
    if ui_mode.as_deref() == Some("overflow") {
        let (tab_h, _, _) = app.top_bars_for(wh, scale);
        let tl = toolbar::compute_layout(tab_h, ww, scale);
        let info = app.toolbar_info();
        let st = app.menu_state_for(MenuAnchor::ToolbarOverflow);
        if let Some(ov) = tl.overflow_btn {
            app.popup_menu.open_toolbar_overflow(
                ov.x as i32,
                (ov.y + ov.h) as i32,
                ww,
                wh,
                scale,
                &tl.overflow_groups,
                &st,
                info.can_prev,
                info.can_next,
                &app.key_bindings,
                app.text.as_mut(),
            );
        }
    }
    if !app.tabs.is_empty() {
        app.sidebar.open = ui_mode.as_deref() == Some("sidebar");
        if let Some(t) = app.tabs.active_tab_mut() {
            t.sidebar_open = app.sidebar.open;
        }
        if app.sidebar.open {
            app.ensure_sidebar_tab_data();
        }
        match ui_mode.as_deref() {
            Some("find") => {
                app.open_find_bar();
                app.rebuild_layout_for(scale);
            }
            Some("marker") => app.tool_panel.open_at(PanelKind::Marker, (160.0 * scale) as i32, (80.0 * scale) as i32),
            Some("pen") => app.tool_panel.open_at(PanelKind::Pen, (220.0 * scale) as i32, (80.0 * scale) as i32),
            Some("textbox") => {
                if let Some(t) = app.tabs.active_tab_mut() {
                    let id = t.annots.begin_new_textbox(0, (120.0, 160.0), annot::DEFAULT_TEXTBOX_FILL, annot::DEFAULT_TEXTBOX_TEXT, 11.0, "D:20261214100000Z".to_string());
                    if let Some(a) = t.annots.items_mut().iter_mut().find(|a| a.id == id) {
                        a.note_text = "Sample text box\nहिन्दी ગુજરાતી".to_string();
                    }
                    if let Some(a) = t.annots.get(id).cloned() {
                        app.note_editor = Some(NoteEditor::from_annot(&a, false, false));
                    }
                }
            }
            Some("shortcuts") => app.shortcuts_panel = Some(ShortcutsPanel::new()),
            Some("settings") => app.settings_panel = Some(SettingsPanel::new(&app.prefs)),
            Some("extract") => {
                if let Some(t) = app.tabs.active_tab() {
                    app.extract_panel = Some(ExtractPanel::new(t.page, t.page_sizes.len(), false));
                }
            }
            Some("menu") => {
                let st = app.menu_state_for(MenuAnchor::Hamburger);
                app.popup_menu.open_main(MenuAnchor::Hamburger, (12.0 * scale) as i32, (74.0 * scale) as i32, ww, wh, scale, &st, &app.key_bindings, app.text.as_mut());
            }
            Some("menu-view") | Some("menu-tools") => {
                let row = if ui_mode.as_deref() == Some("menu-view") { 1 } else { 2 };
                let st = app.menu_state_for(MenuAnchor::Hamburger);
                app.popup_menu.open_main(MenuAnchor::Hamburger, (12.0 * scale) as i32, (74.0 * scale) as i32, ww, wh, scale, &st, &app.key_bindings, app.text.as_mut());
                app.popup_menu.select_and_open_submenu(row, ww, wh, scale, app.text.as_mut());
            }
            Some("note") => {
                if let Some(t) = app.tabs.active_tab_mut() {
                    let id = t.annots.begin_new_note(0, (120.0, 140.0), 20.0, annot::DEFAULT_NOTE_COLOR, "D:20261209060000".to_string());
                    t.annots.set_note_fields_live(id, "Sample sticky note text\nLine 2", annot::DEFAULT_NOTE_COLOR, 20.0);
                    let ed = NoteEditor::new(id, false, "Sample sticky note text\nLine 2", annot::DEFAULT_NOTE_COLOR, 20.0, annot::AnnotState::New, "D:20261209060000", false);
                    app.note_editor = Some(ed);
                }
            }
            _ => {}
        }
    }

    let Ok(rgba_len) = safe_alloc::checked_bitmap_len(ww, wh, 4, "shot image") else {
        return 1;
    };
    let Ok(mut rgba) = safe_alloc::try_bytes_zeroed(rgba_len, "shot image") else {
        return 1;
    };
    app.compose_frame_bands(ww, wh, scale, |y0, bh, band| {
        for r in 0..bh {
            let src_row = &band[(r as usize) * (ww as usize)..((r + 1) as usize) * (ww as usize)];
            let dst_off = ((y0 + r) as usize) * (ww as usize) * 4;
            for (x, &px) in src_row.iter().enumerate() {
                let o = dst_off + x * 4;
                rgba[o] = ((px >> 16) & 0xFF) as u8;
                rgba[o + 1] = ((px >> 8) & 0xFF) as u8;
                rgba[o + 2] = (px & 0xFF) as u8;
                rgba[o + 3] = 255;
            }
        }
    });
    if let Some(dir) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = fs::create_dir_all(dir);
    }
    if let Err(err) = image::save_buffer_with_format(&out_path, &rgba, ww, wh, image::ColorType::Rgba8, image::ImageFormat::Png) {
        eprintln!("Failed saving shot '{}': {err}", out_path.display());
        return 1;
    }
    0
}

fn cmd_dump_text(args: &[String]) -> i32 {
    if args.len() != 3 {
        eprintln!("Usage: pdf_spike --dump-text <file.pdf> <page_1based>");
        return 1;
    }
    let Ok(page_1) = args[2].parse::<usize>() else {
        eprintln!("Error: invalid page number '{}'.", args[2]);
        return 1;
    };
    if page_1 == 0 {
        eprintln!("Error: page number must be >= 1.");
        return 1;
    }
    let doc = match HayroDocument::open(Path::new(&args[1])) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("Error: {err}");
            return 1;
        }
    };
    match doc.page_text(page_1 - 1) {
        Ok(text) => {
            println!("{}", text.as_string());
            0
        }
        Err(err) => {
            eprintln!("Error: {err}");
            1
        }
    }
}

fn cmd_find(args: &[String]) -> i32 {
    if args.len() != 3 {
        eprintln!("Usage: pdf_spike --find <file.pdf> <query>");
        return 1;
    }
    let doc = match HayroDocument::open(Path::new(&args[1])) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("Error: {err}");
            return 1;
        }
    };
    let count = doc.page_count();
    for page in 0..count {
        match doc.page_text(page) {
            Ok(text) => {
                let matches = search::find_matches(&text, &args[2], false);
                if let Some(first) = matches.first() {
                    println!("Page {}: {} matches, first={:?}", page + 1, matches.len(), first.boxes);
                } else {
                    println!("Page {}: 0 matches", page + 1);
                }
            }
            Err(err) => {
                eprintln!("Page {} error: {err}", page + 1);
                return 1;
            }
        }
    }
    0
}

fn main() {
    let start_instant = Instant::now();
    crash::install_panic_hook();
    let args: Vec<String> = env::args().skip(1).collect();
    if let Some(code) = run_cli_mode(&args) {
        process::exit(code);
    }

    let bypass_ipc = env::var_os("PDF_SPIKE_MEMSTATS_SUITE").is_some()
        || env::var_os("PDF_SPIKE_MEMSTATS_FLOW").is_some()
        || env::var_os("PDF_SPIKE_MEMSTATS_MD").is_some()
        || env::var_os("PDF_SPIKE_MEMSTATS_EPUB").is_some();
    let _instance_guard = if bypass_ipc {
        None
    } else {
        match single_instance::try_acquire_or_forward(&args) {
            single_instance::InstanceRole::ForwardedAndExit => process::exit(0),
            single_instance::InstanceRole::Primary(guard) => guard,
        }
    };

    // Reserve a 16 MB virtual stack (committed on demand) for deep document rendering/parsing.
    let handle = std::thread::Builder::new()
        .name("ui".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || run_gui(args, start_instant))
        .expect("Failed to spawn UI thread");
    if handle.join().is_err() {
        process::exit(1);
    }
}

fn run_gui(args: Vec<String>, start_instant: Instant) {
    use winit::platform::windows::EventLoopBuilderExtWindows;
    crash::register_ui_thread();

    let prefs = lastpos::load_prefs();
    let text = match TextRenderer::load() {
        Ok(t) => Some(t),
        Err(err) => {
            eprintln!("Warning: {err}");
            None
        }
    };

    let mut tabs = TabList::new(open_viewer_doc);
    let mut initial_error = None;
    let saved_lp_items = if prefs.remember_position {
        lastpos::lastpos_file_path()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|t| lastpos::parse_lastpos_all(&t))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    if !args.is_empty() {
        for arg in &args {
            let p = Path::new(arg);
            let norm = tabs::normalize_path(p);
            let ts = lastpos::find_lastpos(&saved_lp_items, &norm).and_then(|e| e.text_settings);
            match tabs.open_file_with_settings(p, ts) {
                Ok(()) => {
                    let _ = recent::record_recent(&norm);
                }
                Err(err) => {
                    eprintln!("Error: {err}");
                    initial_error = Some(err);
                }
            }
        }
        if tabs.len() > 1 {
            if let Err(err) = tabs.switch_to(0) {
                eprintln!("Error: {err}");
                initial_error = Some(err);
            }
        }
    } else if prefs.reopen_session {
        let sess = session::load_session();
        if !sess.paths.is_empty() {
            for p in &sess.paths {
                let norm = tabs::normalize_path(p);
                let ts = lastpos::find_lastpos(&saved_lp_items, &norm).and_then(|e| e.text_settings);
                tabs.add_lazy_tab(p, ts);
            }
            if !tabs.is_empty() {
                let target = sess.active.min(tabs.len() - 1);
                if let Err(err) = tabs.switch_to(target) {
                    eprintln!("Error: {err}");
                    initial_error = Some(err);
                }
            }
        }
    }

    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .with_any_thread(true)
        .build()
        .expect("Failed to create event loop");
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let ipc_win = single_instance::create_ipc_window(proxy.clone(), AppEvent::OpenExternalPaths);

    let mut app = ViewerApp::new(tabs, text, proxy, initial_error, prefs, start_instant);
    app.ipc_window = ipc_win;
    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("Event loop error: {err}");
        process::exit(1);
    }
}

#[cfg(feature = "memstats")]
fn make_demo_cover_png() -> Vec<u8> {
    let img: image::ImageBuffer<image::Rgb<u8>, Vec<u8>> = image::ImageBuffer::from_fn(480, 660, |x, y| {
        if x < 24 || x > 456 || y < 24 || y > 636 {
            image::Rgb([26, 58, 108])
        } else if y > 220 && y < 380 && (x % 32 == 0 || y % 32 == 0) {
            image::Rgb([205, 220, 240])
        } else {
            let v = ((x as f32 * 0.03).sin() * 40.0 + (y as f32 * 0.02).cos() * 40.0 + 180.0) as u8;
            image::Rgb([235, 242, v.min(255)])
        }
    });
    let mut cur = std::io::Cursor::new(Vec::new());
    let _ = img.write_to(&mut cur, image::ImageFormat::Png);
    cur.into_inner()
}

#[cfg(feature = "memstats")]
fn write_demo_epub3(dest: &Path) {
    let png = make_demo_cover_png();
    let container = r#"<?xml version="1.0"?><container version="1.0"><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
    let opf = r#"<?xml version="1.0"?>
<package version="3.0" xmlns="http://www.idpf.org/2007/opf">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>EPUB 3 Reader Showcase</dc:title>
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
    <item id="notes" href="notes.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="cover"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
    <itemref idref="notes" linear="no"/>
  </spine>
</package>"#;
    let nav = r#"<html><body><nav epub:type="toc"><ol>
  <li><a href="cover.xhtml">Cover</a></li>
  <li><a href="ch1.xhtml">Chapter 1: Typography &amp; Unicode</a><ol><li><a href="ch1.xhtml#sub1">Unicode Showcase</a></li></ol></li>
  <li><a href="ch2.xhtml">Chapter 2: Lists &amp; Tables</a></li>
  <li><a href="notes.xhtml">Endnotes</a></li>
</ol></nav></body></html>"#;
    let css = "p.lead { text-indent: 1.5em; text-align: justify; } h1 { text-align: center; color: #1a3a6c; } .note { color: #0969da; font-size: 0.9em; }";
    let cover = r#"<html><body><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="images/cover.png" width="480" height="660"/></svg></body></html>"#;
    let ch1 = r#"<html><head><link rel="stylesheet" href="style.css"/></head><body>
<h1>Chapter 1 — Typography &amp; CSS</h1>
<p class="lead">Serif reading typography uses Cambria (or Georgia) at 11 pt with justified alignment and first-line indent from the stylesheet. Here is a footnote reference<a href="notes.xhtml#fn1"><sup>1</sup></a>, a jump to <a href="ch2.xhtml">Chapter 2</a>, and an <a href="https://example.com">external link</a>.</p>
<h2 id="sub1">Unicode &amp; Inline Formatting</h2>
<p>Multilingual script check: हिन्दी में क्षत्रिय, विद्यालय, क्रि, त्र, द्य, र्की, किं; ગુજરાતીમાં જ્ઞાન, કૃષ્ણ, પ્રેમ, વિદ્યા, સ્વતંત્ર, કિંમત; <b>bold</b>, <i>italic</i>, <u>underline</u>, <s>strike</s>, <code>inline_code()</code>, H<sub>2</sub>O and x<sup>2</sup>.</p>
<blockquote>A literary blockquote showing left bar indentation and gray tone.</blockquote>
<figure><img src="images/cover.png" alt="Embedded EPUB illustration"/><figcaption>Figure 1: Embedded archive PNG loaded cleanly on demand.</figcaption></figure>
</body></html>"#;
    let ch2 = r#"<html><head><link rel="stylesheet" href="style.css"/></head><body>
<h1>Chapter 2 — Lists, Definitions &amp; Tables</h1>
<ul><li>Outer item<ul><li>Nested bullet item with wrapping text across lines.</li></ul></li></ul>
<ol start="5"><li>Ordered item five</li><li>Ordered item six</li></ol>
<dl><dt>EPUB</dt><dd>Paginated e-book rendered via DirectWrite with a 3-chapter LRU cache.</dd></dl>
<table><tr><th>Feature</th><th>Support</th></tr><tr><td>XHTML + CSS</td><td>Full subset</td></tr><tr><td>3-chapter cache</td><td>LRU bounded</td></tr></table>
</body></html>"#;
    let notes = r#"<html><head><link rel="stylesheet" href="style.css"/></head><body>
<h1>Endnotes</h1>
<p id="fn1" class="note">[1] Footnote target referenced from Chapter 1 and kept because it appears in the TOC. Back to <a href="ch1.xhtml">Chapter 1</a>.</p>
</body></html>"#;
    let bytes = zip_read::test_zip_builder::build_zip(&[
        ("mimetype", b"application/epub+zip", false, false),
        ("META-INF/container.xml", container.as_bytes(), true, false),
        ("OEBPS/content.opf", opf.as_bytes(), true, false),
        ("OEBPS/nav.xhtml", nav.as_bytes(), true, false),
        ("OEBPS/style.css", css.as_bytes(), true, false),
        ("OEBPS/cover.xhtml", cover.as_bytes(), true, false),
        ("OEBPS/images/cover.png", &png, false, false),
        ("OEBPS/ch1.xhtml", ch1.as_bytes(), true, false),
        ("OEBPS/ch2.xhtml", ch2.as_bytes(), true, false),
        ("OEBPS/notes.xhtml", notes.as_bytes(), true, false),
    ]);
    let _ = fs::write(dest, bytes);
}

#[cfg(feature = "memstats")]
fn write_demo_epub2(dest: &Path) {
    let png = make_demo_cover_png();
    let container = r#"<?xml version="1.0"?><container version="1.0"><rootfiles><rootfile full-path="OEBPS/book.opf"/></rootfiles></container>"#;
    let opf = r#"<?xml version="1.0"?>
<package version="2.0" xmlns="http://www.idpf.org/2007/opf">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>EPUB 2 Classic NCX Sample</dc:title>
    <dc:creator>pdf_spike</dc:creator>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="cov" href="images/cover.png" media-type="image/png"/>
    <item id="c1" href="part1.html" media-type="application/xhtml+xml"/>
    <item id="c2" href="part2.html" media-type="application/xhtml+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="cov"/>
    <itemref idref="c1"/>
    <itemref idref="c2"/>
  </spine>
</package>"#;
    let ncx = r#"<ncx><navMap>
  <navPoint id="n1"><navLabel><text>Part 1: NCX Opening</text></navLabel><content src="part1.html"/></navPoint>
  <navPoint id="n2"><navLabel><text>Part 2: Unicode &amp; Entities</text></navLabel><content src="part2.html"/></navPoint>
</navMap></ncx>"#;
    let p1 = "<html><body><h1>Part 1: EPUB 2 &mdash; NCX</h1><p>Named &amp; numeric entities: &ldquo;quoted&rdquo;, &copy; 2026, &euro;100, and break:</p><hr/><p style=\"text-indent: 1.5em;\">Paragraph with inline indented CSS and <b>bold</b> prose.</p></body></html>";
    let p2 = "<html><body><h1>Part 2: Hindi &amp; Gujarati</h1><p>हिन्दी क्षत्रिय विद्यालय; ગુજરાતી જ્ઞાન કૃષ્ણ! Jump back to <a href=\"part1.html\">Part 1</a>.</p></body></html>";
    let bytes = zip_read::test_zip_builder::build_zip(&[
        ("mimetype", b"application/epub+zip", false, false),
        ("META-INF/container.xml", container.as_bytes(), true, false),
        ("OEBPS/book.opf", opf.as_bytes(), true, false),
        ("OEBPS/toc.ncx", ncx.as_bytes(), true, false),
        ("OEBPS/images/cover.png", &png, false, false),
        ("OEBPS/part1.html", p1.as_bytes(), true, false),
        ("OEBPS/part2.html", p2.as_bytes(), true, false),
    ]);
    let _ = fs::write(dest, bytes);
}

#[cfg(test)]
mod r5_tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};

    #[test]
    fn scratch_buf_reuses_and_shrinks_when_oversized() {
        let mut buf = Vec::new();
        assert!(ensure_scratch_buf(&mut buf, 1000, BG_COLOR));
        let cap1 = buf.capacity();
        assert!(cap1 >= 1000);
        // Reuses existing capacity for smaller or equal buffers.
        assert!(ensure_scratch_buf(&mut buf, 800, BG_COLOR));
        assert_eq!(buf.capacity(), cap1);
        // Shrinks when capacity > 2 * len.
        assert!(ensure_scratch_buf(&mut buf, 100, BG_COLOR));
        assert!(buf.capacity() < cap1);
    }

    #[test]
    fn repeated_ui_overlays_and_sidebar_draw_no_gdi_or_heap_leak() {
        let mut frame = vec![0u32; 1280 * 800];
        // Warm up one-time Win32 GDI process state before baseline GDI sampling.
        if let Ok(mut warm) = TextRenderer::load() {
            let _ = warm.measure_text("Warmup", 13.0);
            warm.draw_text_in_rect(&mut frame, 1280, 800, 0, 0, 120, 24, "Warmup", 13.0, 0x00FF_FFFF, false, false);
        }
        let gdi_before = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        let mut tr = TextRenderer::load().ok();
        let prefs = lastpos::Prefs::default();
        let bindings = keys::default_table();

        let run_cycle = |tr: Option<&mut TextRenderer>, frame: &mut [u32]| {
            let mut tr = tr;
            let mut sp = SettingsPanel::new(&prefs);
            let _ = sp.on_mouse_move(640.0, 400.0, 1280, 800, 1.0, &prefs);
            sp.draw(frame, 1280, 800, 1.0, &prefs, tr.as_deref_mut());

            let mut sc = ShortcutsPanel::new();
            sc.draw(frame, 1280, 800, 1.0, &bindings, tr.as_deref_mut());
            let _ = sc.on_mouse_move(640.0, 360.0, 1280, 800, 1.0, &bindings, tr.as_deref_mut());
            sc.draw(frame, 1280, 800, 1.0, &bindings, tr.as_deref_mut());

            let mut sb = SidebarState::default();
            sb.open = true;
            if let Some(sl) = sidebar::compute_layout(true, 240, 60, 800, 1.0) {
                sidebar::draw(frame, 1280, 800, &sl, &mut sb, None, &[], tr);
            }
            sb.close();
        };

        // Warm up TextRenderer bounded font cache (<= 8 HFONTs) and DIB once.
        run_cycle(tr.as_mut(), &mut frame);
        let gdi_warm = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        #[cfg(feature = "memstats")]
        let s0 = memstats::sample();

        for _ in 0..20 {
            run_cycle(tr.as_mut(), &mut frame);
        }

        let gdi_after = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        assert_eq!(gdi_after, gdi_warm, "GDI leaked across UI overlay cycles: {gdi_warm} -> {gdi_after}");
        #[cfg(feature = "memstats")]
        {
            let s1 = memstats::sample();
            let delta = (s1.live_heap as isize - s0.live_heap as isize).unsigned_abs();
            assert!(delta < 16 * 1024, "Unexpected live_heap delta across 20 overlay cycles: {delta} B");
        }

        drop(tr);
        let gdi_dropped = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
        assert_eq!(gdi_dropped, gdi_before, "TextRenderer leaked GDI objects on Drop: {gdi_before} -> {gdi_dropped}");
    }

    #[test]
    fn blend_rects_clip_offscreen_and_zero_sized_without_panic() {
        let (win_w, win_h) = (64u32, 48u32);
        let mut dst = vec![0x00FF_FFFFu32; (win_w * win_h) as usize];
        let col = Color::rgb(255, 224, 51);

        let offscreen_cases = [
            (-50, 10, 20, 10),         // wholly left
            (70, 10, 20, 10),          // wholly right
            (64, 10, 20, 10),          // flush past right edge
            (10, -40, 20, 10),         // wholly above
            (10, 50, 20, 10),          // wholly below
            (10, 48, 20, 10),          // flush past bottom edge
            (10, 10, 0, 10),           // zero width
            (10, 10, 10, 0),           // zero height
            (-50, 10, u32::MAX, 10),   // huge width across viewport
        ];
        for (x, y, w, h) in offscreen_cases {
            blend_multiply_rect(&mut dst, win_w, win_h, x, y, w, h, col);
            blend_rect(&mut dst, win_w, win_h, x, y, w, h, 66, 133, 244, 95);
        }
        // Only the huge-width case (-50, 10, u32::MAX, 10) touches row 10..20.
        assert_eq!(dst[0], 0x00FF_FFFF);
        assert_ne!(dst[10 * win_w as usize], 0x00FF_FFFF);
    }
}
