use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows_sys::Win32::UI::Controls::Dialogs::{
    CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW, GetOpenFileNameW, GetSaveFileNameW,
    OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDNO, IDYES, MB_ICONERROR, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO, MB_YESNOCANCEL,
    MessageBoxW, SW_SHOWNORMAL,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::annot::{Color, PRESET_COLORS};
use crate::flow_layout::TEXT_SIZE_PRESETS;
use crate::icons;
use crate::keys::{self, Action, KeyDesc};
use crate::text::TextRenderer;
use crate::toolbar::{OverflowGroup, RectPx};

pub const ZOOM_LEVELS: [u32; 13] = [25, 50, 75, 100, 125, 150, 200, 300, 400, 500, 600, 800, 900];

const FONT_PX: f64 = 13.0;
const ROW_H_PX: f64 = 26.0;
const SEP_H_PX: f64 = 9.0;
const PAD_Y_PX: f64 = 4.0;
const CHECK_PAD_PX: f64 = 24.0;
const RIGHT_PAD_PX: f64 = 22.0;
const SHORTCUT_GAP_PX: f64 = 18.0;
const MIN_MENU_W_PX: f64 = 120.0;

const MENU_BG: u32 = 0x002B2B2B;
const MENU_BORDER: u32 = 0x00484848;
const MENU_HOVER_BG: u32 = 0x003D5A80;
const MENU_TEXT: u32 = 0x00E6E6E6;
const MENU_DISABLED: u32 = 0x00757575;
const MENU_SHORTCUT: u32 = 0x00A0A0A0;
const MENU_SEP: u32 = 0x00424242;

const ID_OPEN: u16 = 1;
const ID_CLOSE_TAB: u16 = 2;
const ID_EXIT: u16 = 3;
const ID_FIT_WIDTH: u16 = 4;
const ID_FIT_PAGE: u16 = 5;
const ID_CONTINUOUS: u16 = 6;
const ID_TOOLBAR: u16 = 7;
const ID_ROTATE_LEFT: u16 = 8;
const ID_ROTATE_RIGHT: u16 = 9;
const ID_FIND: u16 = 10;
const ID_FIND_NEXT: u16 = 11;
const ID_FIND_PREV: u16 = 12;
const ID_COPY: u16 = 13;
const ID_CHANGE_COLOR: u16 = 18;
const ID_DELETE_ANNOT: u16 = 19;
const ID_CUSTOM_COLOR: u16 = 20;
const ID_SAVE: u16 = 21;
const ID_SAVE_AS: u16 = 22;
const ID_PEN: u16 = 23;
const ID_MARKER: u16 = 24;
const ID_SIDEBAR: u16 = 25;
const ID_TOGGLE_BOOKMARK: u16 = 26;
const ID_TOGGLE_FAVOURITE: u16 = 27;
const ID_RENAME_ITEM: u16 = 28;
const ID_DELETE_SIDEBAR_ITEM: u16 = 29;
const ID_SHOW_SIDEBAR_ITEMS: u16 = 30;
const ID_FAVOURITES_ALL: u16 = 31;
const ID_CONTEXT_BOOKMARK: u16 = 32;
const ID_CONTEXT_FAVOURITE: u16 = 33;
const ID_PRINT: u16 = 34;
const ID_BOOK_VIEW: u16 = 35;
const ID_COVER_ALONE: u16 = 36;
const ID_EDIT_SAVED_MARKS: u16 = 37;
const ID_SHORTCUTS: u16 = 38;
const ID_ADD_NOTE: u16 = 39;
const ID_EXTRACT_PAGES: u16 = 40;
const ID_WRAP_LINES: u16 = 41;
const ID_TEXT_SMALLER: u16 = 42;
const ID_TEXT_LARGER: u16 = 43;
const ID_TEXT_RESET: u16 = 44;
const ID_SERIF_FONT: u16 = 45;
const ID_CLEAR_RECENT: u16 = 46;
const ID_MARKER_PANEL: u16 = 49;
const ID_PEN_PANEL: u16 = 50;
const ID_FOCUS_PAGE_BOX: u16 = 51;
const ID_PREV_PAGE: u16 = 52;
const ID_NEXT_PAGE: u16 = 53;
const ID_SETTINGS: u16 = 54;
const ID_SEARCH_BROWSER: u16 = 55;
const ID_EXPORT_ANNOTS: u16 = 57;
const ID_THUMB_GRID: u16 = 60;
const ID_SPLIT_VIEW: u16 = 61;
const ID_SPLIT_OPEN_FILE: u16 = 62;
const ID_SPLIT_CLOSE: u16 = 63;
const ID_RELOAD: u16 = 64;
const ID_MANUAL: u16 = 65;
const ID_ZOOM_BASE: u16 = 100;
const ID_COLOR_BASE: u16 = 200;
const ID_TEXT_SIZE_BASE: u16 = 300;
const ID_RECENT_BASE: u16 = 400;

static CUSTOM_COLORS: Mutex<[u32; 16]> = Mutex::new([0x00FF_FFFF; 16]);

/// Choice made in the unsaved-changes confirmation prompt.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CloseConfirm {
    Save,
    Discard,
    Cancel,
}

/// Action returned from a menu item.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Open,
    OpenRecent(usize),
    ClearRecent,
    Save,
    SaveAs,
    ExtractPages,
    Print,
    CloseTab,
    Exit,
    ZoomPercent(u32),
    FitWidth,
    FitPage,
    PrevPage,
    NextPage,
    FocusPageBox,
    RotateLeft,
    RotateRight,
    ToggleContinuous,
    ToggleBookView,
    ToggleCoverAlone,
    ToggleToolbar,
    ToggleSidebar,
    ToggleBookmark,
    ToggleFavourite,
    RenameSidebarItem,
    DeleteSidebarItem,
    ShowSidebarItems,
    ShowAllFavourites,
    ContextBookmark,
    ContextFavourite,
    Find,
    FindNext,
    FindPrev,
    Copy,
    ToggleMarker,
    OpenMarkerPanel,
    TogglePen,
    OpenPenPanel,
    ToggleEditSavedMarks,
    ShowShortcuts,
    ShowSettings,
    SearchInBrowser,
    HighlightSelection(Color),
    HighlightSelectionCustom,
    AddNote,
    AnnotColor(Color),
    AnnotCustomColor,
    ChangeAnnotColor,
    DeleteAnnotation,
    ToggleWrapLines,
    ToggleSerifFont,
    TextSizeSmaller,
    TextSizeLarger,
    TextSizeReset,
    TextSizePt(u32),
    ExportAnnotations,
    ToggleThumbnailGrid,
    ToggleLightUi,
    SetUiTheme(bool),
    SetPageTheme(crate::lastpos::ReadingMode),
    OpenManual,
    ToggleSplitView,
    SplitOpenFile,
    CloseSplitView,
    Reload,
}

/// Identifies where an open menu was anchored so triggers can toggle or switch cleanly.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuAnchor {
    Hamburger,
    ZoomButton,
    ToolbarOverflow,
    Context,
    ColorPicker,
    SidebarBookmark,
    SidebarFavourite,
}

/// Outcome of handling a key press while a popup menu is open.
pub enum MenuKeyResult {
    Handled,
    Closed,
    Action(MenuAction),
}

/// Outcome of handling a left mouse press inside an open menu panel.
pub enum MenuClickResult {
    HitPanel,
    Action(MenuAction),
    Outside,
}

/// Current viewer state used to build menu items and check marks.
pub struct MenuState {
    pub has_doc: bool,
    pub supports_text: bool,
    pub supports_annotations: bool,
    pub is_dirty: bool,
    pub zoom_percent: u32,
    pub continuous: bool,
    pub book_view: bool,
    pub cover_alone: bool,
    pub show_toolbar: bool,
    pub sidebar_open: bool,
    pub can_toggle_sidebar: bool,
    pub can_show_sidebar_items: bool,
    pub is_bookmarked: bool,
    pub is_favourite: bool,
    pub context_has_page: bool,
    pub context_page_bookmarked: bool,
    pub context_page_favourite: bool,
    pub find_open: bool,
    pub has_selection: bool,
    pub over_annot: bool,
    pub over_annot_has_text: bool,
    pub thumb_grid_open: bool,
    pub split_view_open: bool,
    pub split_same_file: bool,
    pub marker_mode: bool,
    pub pen_mode: bool,
    pub edit_saved_marks: bool,
    pub is_flowing: bool,
    pub is_monospace: bool,
    pub wrap_lines: bool,
    pub serif_font: bool,
    pub text_size_pt: u32,
    pub reading_mode: crate::lastpos::ReadingMode,
    pub recent_files: Vec<PathBuf>,
}

/// Pure description of a menu entry.
#[derive(Clone)]
pub enum MenuEntry {
    Item {
        id: u16,
        label: String,
        checked: bool,
        enabled: bool,
        swatch: Option<u32>,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<MenuEntry>,
    },
}

struct MenuPanel {
    entries: Vec<MenuEntry>,
    rect: RectPx,
    row_rects: Vec<RectPx>,
    selected: Option<usize>,
}

/// Self-drawn popup menu stack rendered directly into the viewer pixel buffer.
#[derive(Default)]
pub struct PopupMenuState {
    anchor: Option<MenuAnchor>,
    panels: Vec<MenuPanel>,
    focus_panel: usize,
}

impl PopupMenuState {
    pub fn is_open(&self) -> bool {
        !self.panels.is_empty()
    }

    pub fn anchor(&self) -> Option<MenuAnchor> {
        self.anchor
    }

    pub fn close(&mut self) {
        self.anchor = None;
        self.panels.clear();
        self.focus_panel = 0;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_main(
        &mut self,
        anchor: MenuAnchor,
        x: i32,
        y: i32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        state: &MenuState,
        keys: &[(KeyDesc, Action)],
        text: Option<&mut TextRenderer>,
    ) {
        let entries = if anchor == MenuAnchor::Context {
            build_context_entries(state, keys)
        } else {
            build_main_entries(state, keys)
        };
        self.open_entries(anchor, entries, x, y, win_w, win_h, scale, text);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_zoom(
        &mut self,
        x: i32,
        y: i32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        state: &MenuState,
        text: Option<&mut TextRenderer>,
    ) {
        let anchor = MenuAnchor::ZoomButton;
        self.open_entries(anchor, build_zoom_entries(state), x, y, win_w, win_h, scale, text);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_toolbar_overflow(
        &mut self,
        x: i32,
        y: i32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        groups: &[OverflowGroup],
        state: &MenuState,
        can_prev: bool,
        can_next: bool,
        keys: &[(KeyDesc, Action)],
        text: Option<&mut TextRenderer>,
    ) {
        let entries = build_overflow_entries(groups, state, can_prev, can_next, keys);
        self.open_entries(MenuAnchor::ToolbarOverflow, entries, x, y, win_w, win_h, scale, text);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_color_picker(
        &mut self,
        x: i32,
        y: i32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        active: Color,
        text: Option<&mut TextRenderer>,
    ) {
        let anchor = MenuAnchor::ColorPicker;
        self.open_entries(anchor, build_color_entries(active), x, y, win_w, win_h, scale, text);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_sidebar_context(
        &mut self,
        anchor: MenuAnchor,
        x: i32,
        y: i32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        keys: &[(KeyDesc, Action)],
        text: Option<&mut TextRenderer>,
    ) {
        let entries = build_sidebar_context_entries(true, true, keys);
        self.open_entries(anchor, entries, x, y, win_w, win_h, scale, text);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_entries(
        &mut self,
        anchor: MenuAnchor,
        entries: Vec<MenuEntry>,
        x: i32,
        y: i32,
        win_w: u32,
        win_h: u32,
        scale: f64,
        text: Option<&mut TextRenderer>,
    ) {
        self.close();
        let panel = build_panel(entries, x, y, win_w, win_h, scale, text, true);
        self.panels.push(panel);
        self.anchor = Some(anchor);
        self.focus_panel = 0;
    }

    /// Update hover highlight and open submenus when hovering over menu rows; never closes.
    pub fn on_mouse_move(
        &mut self,
        px: f64,
        py: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        mut text: Option<&mut TextRenderer>,
    ) -> bool {
        let Some((depth, row)) = self.hit_test_panels(px, py) else {
            return self.clear_leaf_selection();
        };

        let mut changed = self.focus_panel != depth || self.panels[depth].selected != Some(row);
        self.focus_panel = depth;
        self.panels[depth].selected = selectable_row(&self.panels[depth].entries, row);

        if let Some(MenuEntry::Submenu { items, .. }) = self.panels[depth].entries.get(row).cloned() {
            if self.panels.len() <= depth + 1 || !panel_matches_submenu(&self.panels[depth + 1], &items) {
                self.panels.truncate(depth + 1);
                let sub = build_submenu_panel(&self.panels[depth], row, items, win_w, win_h, scale, text.as_deref_mut());
                self.panels.push(sub);
                changed = true;
            }
        } else if self.panels.len() > depth + 1 {
            self.panels.truncate(depth + 1);
            changed = true;
        }
        changed
    }

    /// Return the row rectangle when hovering a menu entry disabled because of file type (`text`/`annot` support).
    pub fn hovered_disabled_for_file(&self, px: f64, py: f64, supports_text: bool, supports_annotations: bool) -> Option<RectPx> {
        let (depth, row) = self.hit_test_panels(px, py)?;
        let panel = self.panels.get(depth)?;
        let entry = panel.entries.get(row)?;
        let rr = *panel.row_rects.get(row)?;
        let MenuEntry::Item { id, enabled: false, .. } = entry else {
            return None;
        };
        let blocked_annot = !supports_annotations
            && matches!(
                *id,
                ID_SAVE | ID_SAVE_AS | ID_EXTRACT_PAGES | ID_MARKER | ID_MARKER_PANEL | ID_PEN | ID_PEN_PANEL | ID_EDIT_SAVED_MARKS | ID_ADD_NOTE
            );
        let blocked_text = !supports_text && matches!(*id, ID_FIND | ID_FIND_NEXT | ID_FIND_PREV | ID_COPY);
        (blocked_annot || blocked_text).then_some(rr)
    }

    /// Return the row rect and recent index when hovering an item inside the "Open recent" submenu.
    pub fn hovered_recent_index(&self, px: f64, py: f64) -> Option<(RectPx, usize)> {
        let (depth, row) = self.hit_test_panels(px, py)?;
        let panel = self.panels.get(depth)?;
        let entry = panel.entries.get(row)?;
        let rr = *panel.row_rects.get(row)?;
        let MenuEntry::Item { id, .. } = entry else { return None };
        let n = *id;
        (n >= ID_RECENT_BASE && n < ID_RECENT_BASE + 10).then_some((rr, (n - ID_RECENT_BASE) as usize))
    }

    pub fn hovered_search_browser_rect(&self, px: f64, py: f64) -> Option<RectPx> {
        let (depth, row) = self.hit_test_panels(px, py)?;
        let panel = self.panels.get(depth)?;
        let entry = panel.entries.get(row)?;
        let rr = *panel.row_rects.get(row)?;
        matches!(entry, MenuEntry::Item { id: ID_SEARCH_BROWSER, enabled: true, .. }).then_some(rr)
    }

    /// Handle left mouse press; returns Outside if click was not on any open menu panel.
    pub fn on_left_press(
        &mut self,
        px: f64,
        py: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        text: Option<&mut TextRenderer>,
    ) -> MenuClickResult {
        let Some((depth, row)) = self.hit_test_panels(px, py) else {
            return MenuClickResult::Outside;
        };
        self.focus_panel = depth;
        match self.panels[depth].entries.get(row).cloned() {
            Some(MenuEntry::Item { id, enabled: true, .. }) => {
                self.close();
                action_from_id(id as u32).map_or(MenuClickResult::HitPanel, MenuClickResult::Action)
            }
            Some(MenuEntry::Submenu { items, .. }) => {
                self.open_submenu_at(depth, row, items, win_w, win_h, scale, text);
                MenuClickResult::HitPanel
            }
            _ => MenuClickResult::HitPanel,
        }
    }

    pub fn move_selection(&mut self, dir: i32) {
        let Some(panel) = self.panels.get_mut(self.focus_panel) else { return };
        panel.selected = next_selectable(&panel.entries, panel.selected, dir);
    }

    pub fn select_and_open_submenu(
        &mut self,
        row: usize,
        win_w: u32,
        win_h: u32,
        scale: f64,
        text: Option<&mut TextRenderer>,
    ) -> bool {
        if let Some(panel) = self.panels.get_mut(self.focus_panel) {
            panel.selected = selectable_row(&panel.entries, row);
        }
        self.open_selected_submenu(win_w, win_h, scale, text)
    }

    pub fn open_selected_submenu(
        &mut self,
        win_w: u32,
        win_h: u32,
        scale: f64,
        text: Option<&mut TextRenderer>,
    ) -> bool {
        let depth = self.focus_panel;
        let Some(row) = self.panels.get(depth).and_then(|p| p.selected) else { return false };
        let Some(MenuEntry::Submenu { items, .. }) = self.panels[depth].entries.get(row).cloned() else {
            return false;
        };
        self.open_submenu_at(depth, row, items, win_w, win_h, scale, text);
        self.focus_panel = depth + 1;
        if let Some(sub) = self.panels.get_mut(self.focus_panel) {
            sub.selected = next_selectable(&sub.entries, None, 1);
        }
        true
    }

    pub fn close_inner_submenu(&mut self) -> bool {
        if self.focus_panel == 0 || self.panels.len() <= 1 {
            return false;
        }
        self.panels.truncate(self.focus_panel);
        self.focus_panel -= 1;
        true
    }

    pub fn activate_selected(
        &mut self,
        win_w: u32,
        win_h: u32,
        scale: f64,
        text: Option<&mut TextRenderer>,
    ) -> MenuKeyResult {
        let depth = self.focus_panel;
        let Some(row) = self.panels.get(depth).and_then(|p| p.selected) else {
            return MenuKeyResult::Handled;
        };
        match self.panels[depth].entries.get(row).cloned() {
            Some(MenuEntry::Item { id, enabled: true, .. }) => {
                self.close();
                action_from_id(id as u32).map_or(MenuKeyResult::Closed, MenuKeyResult::Action)
            }
            Some(MenuEntry::Submenu { .. }) => {
                self.open_selected_submenu(win_w, win_h, scale, text);
                MenuKeyResult::Handled
            }
            _ => MenuKeyResult::Handled,
        }
    }

    pub fn draw(
        &self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        mut text: Option<&mut TextRenderer>,
    ) {
        for panel in &self.panels {
            draw_panel(buf, win_w, win_h, scale, panel, text.as_deref_mut());
        }
    }

    fn hit_test_panels(&self, px: f64, py: f64) -> Option<(usize, usize)> {
        for (depth, panel) in self.panels.iter().enumerate().rev() {
            if panel.rect.contains(px, py) {
                for (row, r) in panel.row_rects.iter().enumerate() {
                    if r.contains(px, py) {
                        return Some((depth, row));
                    }
                }
                return Some((depth, usize::MAX));
            }
        }
        None
    }

    fn clear_leaf_selection(&mut self) -> bool {
        let Some(panel) = self.panels.get_mut(self.focus_panel) else { return false };
        if panel.selected.is_some() {
            panel.selected = None;
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn open_submenu_at(
        &mut self,
        depth: usize,
        row: usize,
        items: Vec<MenuEntry>,
        win_w: u32,
        win_h: u32,
        scale: f64,
        text: Option<&mut TextRenderer>,
    ) {
        self.panels[depth].selected = Some(row);
        self.panels.truncate(depth + 1);
        let sub = build_submenu_panel(&self.panels[depth], row, items, win_w, win_h, scale, text);
        self.panels.push(sub);
    }
}

fn item(id: u16, label: String, checked: bool, enabled: bool) -> MenuEntry {
    MenuEntry::Item { id, label, checked, enabled, swatch: None }
}

pub fn build_zoom_entries(state: &MenuState) -> Vec<MenuEntry> {
    let mut items = Vec::with_capacity(ZOOM_LEVELS.len() + 3);
    for (idx, &level) in ZOOM_LEVELS.iter().enumerate() {
        items.push(item(
            ID_ZOOM_BASE + idx as u16,
            format!("{level}%"),
            state.has_doc && state.zoom_percent == level,
            state.has_doc,
        ));
    }
    items.push(MenuEntry::Separator);
    items.push(item(ID_FIT_WIDTH, "Fit width".to_string(), false, state.has_doc));
    items.push(item(ID_FIT_PAGE, "Fit page".to_string(), false, state.has_doc));
    items
}

pub fn build_color_entries(active: Color) -> Vec<MenuEntry> {
    let mut items = Vec::with_capacity(PRESET_COLORS.len() + 2);
    for (idx, (name, col)) in PRESET_COLORS.iter().enumerate() {
        items.push(MenuEntry::Item {
            id: ID_COLOR_BASE + idx as u16,
            label: (*name).to_string(),
            checked: *col == active,
            enabled: true,
            swatch: Some(col.to_rgb_u32()),
        });
    }
    items.push(MenuEntry::Separator);
    items.push(item(ID_CUSTOM_COLOR, "Custom...".to_string(), false, true));
    items
}

fn with_shortcut(keys: &[(KeyDesc, Action)], label: &str, action: Action) -> String {
    match keys::shortcut_text(keys, action) {
        Some(sc) => format!("{label}\t{sc}"),
        None => label.to_string(),
    }
}

pub fn build_recent_entries(paths: &[PathBuf]) -> Vec<MenuEntry> {
    let mut items = Vec::with_capacity(paths.len().min(10) + 3);
    if paths.is_empty() {
        items.push(item(0, "(Empty)".to_string(), false, false));
    } else {
        for (i, p) in paths.iter().take(10).enumerate() {
            let name = p.file_name().map_or_else(|| p.to_string_lossy().to_string(), |n| n.to_string_lossy().to_string());
            items.push(item(ID_RECENT_BASE + i as u16, name, false, true));
        }
    }
    items.push(MenuEntry::Separator);
    items.push(item(ID_CLEAR_RECENT, "Clear list".to_string(), false, !paths.is_empty()));
    items
}

pub fn build_overflow_entries(
    groups: &[OverflowGroup],
    state: &MenuState,
    can_prev: bool,
    can_next: bool,
    keys: &[(KeyDesc, Action)],
) -> Vec<MenuEntry> {
    let can_annot = state.has_doc && state.supports_annotations;
    let can_text = state.has_doc && state.supports_text;
    let mut items = Vec::new();
    for g in groups {
        match g {
            OverflowGroup::PrevNext => {
                items.push(item(ID_PREV_PAGE, with_shortcut(keys, "Previous page", Action::PrevPage), false, can_prev));
                items.push(item(ID_NEXT_PAGE, with_shortcut(keys, "Next page", Action::NextPage), false, can_next));
            }
            OverflowGroup::PageJump => {
                items.push(item(ID_FOCUS_PAGE_BOX, with_shortcut(keys, "Go to page", Action::FocusPageBox), false, state.has_doc));
            }
            OverflowGroup::Zoom => {
                if state.has_doc {
                    items.push(MenuEntry::Submenu { label: "Zoom".to_string(), items: build_zoom_entries(state) });
                } else {
                    items.push(item(0, "Zoom".to_string(), false, false));
                }
            }
            OverflowGroup::Marker => {
                items.push(item(ID_MARKER, with_shortcut(keys, "Marker", Action::ToggleMarker), can_annot && state.marker_mode, can_annot));
                items.push(item(ID_MARKER_PANEL, "Marker options...".to_string(), false, can_annot));
            }
            OverflowGroup::Pen => {
                items.push(item(ID_PEN, with_shortcut(keys, "Pen", Action::TogglePen), can_annot && state.pen_mode, can_annot));
                items.push(item(ID_PEN_PANEL, "Pen options...".to_string(), false, can_annot));
            }
            OverflowGroup::Find => {
                items.push(item(ID_FIND, with_shortcut(keys, "Find...", Action::Find), can_text && state.find_open, can_text));
            }
            OverflowGroup::Rotate => {
                items.push(item(ID_ROTATE_RIGHT, with_shortcut(keys, "Rotate right", Action::RotateRight), false, state.has_doc));
                items.push(item(ID_ROTATE_LEFT, with_shortcut(keys, "Rotate left", Action::RotateLeft), false, state.has_doc));
            }
            OverflowGroup::Print => {
                items.push(item(ID_PRINT, with_shortcut(keys, "Print...", Action::Print), false, state.has_doc));
            }
        }
    }
    items
}

fn build_file_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    let can_annot = state.has_doc && state.supports_annotations;
    vec![
        item(ID_OPEN, with_shortcut(keys, "Open...", Action::OpenFile), false, true),
        MenuEntry::Submenu { label: "Open recent".to_string(), items: build_recent_entries(&state.recent_files) },
        item(ID_RELOAD, with_shortcut(keys, "Reload", Action::Reload), false, state.has_doc),
        item(ID_SAVE, with_shortcut(keys, "Save", Action::Save), false, can_annot && state.is_dirty),
        item(ID_SAVE_AS, with_shortcut(keys, "Save as...", Action::SaveAs), false, can_annot),
        item(ID_EXTRACT_PAGES, with_shortcut(keys, "Extract pages (PDF)...", Action::ExtractPages), false, can_annot),
        item(ID_PRINT, with_shortcut(keys, "Print...", Action::Print), false, state.has_doc),
        MenuEntry::Separator,
        item(ID_CLOSE_TAB, with_shortcut(keys, "Close tab", Action::CloseTab), false, state.has_doc),
        item(ID_EXIT, with_shortcut(keys, "Exit", Action::Quit), false, true),
    ]
}

fn build_split_view_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    vec![
        item(ID_SPLIT_VIEW, with_shortcut(keys, "Same file (side by side)", Action::ToggleSplitView), state.split_view_open && state.split_same_file, state.has_doc),
        item(ID_SPLIT_OPEN_FILE, "Open another file...".to_string(), state.split_view_open && !state.split_same_file, state.has_doc),
        MenuEntry::Separator,
        item(ID_SPLIT_CLOSE, "Close split view".to_string(), false, state.split_view_open),
    ]
}

fn build_view_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    let mut items = vec![
        item(ID_FIT_WIDTH, with_shortcut(keys, "Fit width", Action::FitWidth), false, state.has_doc),
        item(ID_FIT_PAGE, with_shortcut(keys, "Fit page", Action::FitPage), false, state.has_doc),
        MenuEntry::Separator,
        item(ID_CONTINUOUS, with_shortcut(keys, "Continuous scroll", Action::ToggleContinuous), state.has_doc && state.continuous, state.has_doc),
        item(ID_BOOK_VIEW, with_shortcut(keys, "Book view", Action::ToggleBookView), state.has_doc && state.book_view, state.has_doc),
        item(ID_COVER_ALONE, "Cover page alone".to_string(), state.has_doc && state.cover_alone, state.has_doc),
        MenuEntry::Submenu { label: "Split view".to_string(), items: build_split_view_entries(state, keys) },
        MenuEntry::Separator,
        item(ID_ROTATE_LEFT, with_shortcut(keys, "Rotate left", Action::RotateLeft), false, state.has_doc),
        item(ID_ROTATE_RIGHT, with_shortcut(keys, "Rotate right", Action::RotateRight), false, state.has_doc),
        MenuEntry::Separator,
        MenuEntry::Submenu {
            label: "UI theme".to_string(),
            items: vec![
                item(ID_UI_DARK, "Dark".to_string(), !crate::tabbar::is_light_ui(), true),
                item(ID_UI_LIGHT, "Light".to_string(), crate::tabbar::is_light_ui(), true),
            ],
        },
        MenuEntry::Submenu {
            label: "Page theme".to_string(),
            items: vec![
                item(ID_PAGE_NORMAL, "Normal".to_string(), state.reading_mode == crate::lastpos::ReadingMode::Normal, true),
                item(ID_PAGE_DARK, "Dark".to_string(), state.reading_mode == crate::lastpos::ReadingMode::Dark, true),
                item(ID_PAGE_SEPIA, "Sepia".to_string(), state.reading_mode == crate::lastpos::ReadingMode::Sepia, true),
            ],
        },
        MenuEntry::Separator,
        item(ID_TOOLBAR, with_shortcut(keys, "Show toolbar", Action::ToggleToolbar), state.show_toolbar, true),
        item(ID_SIDEBAR, with_shortcut(keys, "Bookmarks sidebar", Action::ToggleSidebar), state.sidebar_open, state.can_toggle_sidebar),
    ];
    if state.has_doc && state.is_flowing {
        items.push(MenuEntry::Separator);
        if state.is_monospace {
            items.push(item(ID_WRAP_LINES, with_shortcut(keys, "Wrap lines", Action::ToggleWrapLines), state.wrap_lines, true));
        } else {
            items.push(item(ID_SERIF_FONT, "Serif font".to_string(), state.serif_font, true));
        }
        items.push(MenuEntry::Submenu { label: "Text size".to_string(), items: build_text_size_entries(state, keys) });
    }
    items
}

fn build_goto_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    let can_text = state.has_doc && state.supports_text;
    vec![
        item(ID_FOCUS_PAGE_BOX, with_shortcut(keys, "Go to page...", Action::FocusPageBox), false, state.has_doc),
        item(ID_THUMB_GRID, with_shortcut(keys, "Page grid", Action::ToggleThumbnailGrid), state.has_doc && state.thumb_grid_open, state.has_doc),
        item(ID_PREV_PAGE, with_shortcut(keys, "Previous page", Action::PrevPage), false, state.has_doc),
        item(ID_NEXT_PAGE, with_shortcut(keys, "Next page", Action::NextPage), false, state.has_doc),
        MenuEntry::Separator,
        item(ID_FIND, with_shortcut(keys, "Find...", Action::Find), false, can_text),
        item(ID_FIND_NEXT, with_shortcut(keys, "Find next", Action::FindNext), false, can_text && state.find_open),
        item(ID_FIND_PREV, with_shortcut(keys, "Find previous", Action::FindPrev), false, can_text && state.find_open),
        item(ID_SEARCH_BROWSER, with_shortcut(keys, "Search in browser", Action::SearchInBrowser), false, can_text && state.has_selection),
    ]
}

fn build_annotate_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    let can_annot = state.has_doc && state.supports_annotations;
    vec![
        item(ID_MARKER, with_shortcut(keys, "Marker", Action::ToggleMarker), can_annot && state.marker_mode, can_annot),
        item(ID_PEN, with_shortcut(keys, "Pen", Action::TogglePen), can_annot && state.pen_mode, can_annot),
        item(ID_ADD_NOTE, with_shortcut(keys, "Add note", Action::AddNote), false, can_annot),
        MenuEntry::Separator,
        item(ID_EDIT_SAVED_MARKS, with_shortcut(keys, "Edit saved marks", Action::ToggleEditSavedMarks), state.edit_saved_marks, !state.has_doc || state.supports_annotations),
        item(ID_EXPORT_ANNOTS, with_shortcut(keys, "Export annotations...", Action::ExportAnnotations), false, can_annot),
    ]
}

fn build_bookmarks_favs_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    vec![
        item(ID_TOGGLE_BOOKMARK, with_shortcut(keys, "Edit Bookmark", Action::ToggleBookmark), state.has_doc && state.is_bookmarked, state.has_doc),
        item(ID_TOGGLE_FAVOURITE, with_shortcut(keys, "Edit Favourite", Action::ToggleFavourite), state.has_doc && state.is_favourite, state.has_doc),
        MenuEntry::Separator,
        item(ID_FAVOURITES_ALL, "Favourites (all files)".to_string(), false, true),
    ]
}

pub fn build_main_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    vec![
        MenuEntry::Submenu { label: "File".to_string(), items: build_file_entries(state, keys) },
        MenuEntry::Submenu { label: "View".to_string(), items: build_view_entries(state, keys) },
        MenuEntry::Submenu { label: "Jump To".to_string(), items: build_goto_entries(state, keys) },
        MenuEntry::Submenu { label: "Annotate".to_string(), items: build_annotate_entries(state, keys) },
        MenuEntry::Submenu { label: "Bookmarks & Favourites".to_string(), items: build_bookmarks_favs_entries(state, keys) },
        MenuEntry::Separator,
        item(ID_SETTINGS, with_shortcut(keys, "Settings...", Action::ShowSettings), false, true),
        item(ID_SHORTCUTS, with_shortcut(keys, "Keyboard shortcuts...", Action::ShowShortcuts), false, true),
        item(ID_MANUAL, "Manual".to_string(), false, true),
    ]
}

pub fn build_text_size_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    let mut items = vec![
        item(ID_TEXT_SMALLER, with_shortcut(keys, "Smaller", Action::TextSizeSmaller), false, true),
        item(ID_TEXT_LARGER, with_shortcut(keys, "Larger", Action::TextSizeLarger), false, true),
        item(ID_TEXT_RESET, with_shortcut(keys, "Reset", Action::TextSizeReset), false, true),
        MenuEntry::Separator,
    ];
    for (idx, &pt) in TEXT_SIZE_PRESETS.iter().enumerate() {
        items.push(item(ID_TEXT_SIZE_BASE + idx as u16, format!("{pt} pt"), state.text_size_pt == pt, true));
    }
    items
}

const ID_HL_YELLOW: u16 = 901;
const ID_HL_GREEN: u16 = 902;
const ID_HL_BLUE: u16 = 903;
const ID_HL_PINK: u16 = 904;
const ID_HL_RED: u16 = 905;
const ID_HL_CUSTOM: u16 = 906;
const ID_TOGGLE_LIGHT_UI: u16 = 907;
const ID_UI_DARK: u16 = 908;
const ID_UI_LIGHT: u16 = 909;
const ID_PAGE_NORMAL: u16 = 910;
const ID_PAGE_DARK: u16 = 911;
const ID_PAGE_SEPIA: u16 = 912;

pub fn build_context_entries(state: &MenuState, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    if state.over_annot {
        let mut entries = Vec::with_capacity(5);
        if state.has_doc && state.supports_text && (state.has_selection || state.over_annot_has_text) {
            entries.push(item(ID_COPY, with_shortcut(keys, "Copy", Action::Copy), false, true));
            entries.push(item(ID_SEARCH_BROWSER, with_shortcut(keys, "Search in browser", Action::SearchInBrowser), false, true));
            entries.push(MenuEntry::Separator);
        }
        entries.push(item(ID_CHANGE_COLOR, "Change color...".to_string(), false, true));
        entries.push(item(ID_DELETE_ANNOT, with_shortcut(keys, "Delete", Action::DeleteAnnotation), false, true));
        return entries;
    }
    let can_copy = state.has_doc && state.supports_text && state.has_selection;
    let can_hl = can_copy && state.supports_annotations;
    let mut entries = vec![
        item(ID_COPY, with_shortcut(keys, "Copy", Action::Copy), false, can_copy),
        item(ID_SEARCH_BROWSER, with_shortcut(keys, "Search in browser", Action::SearchInBrowser), false, can_copy),
    ];
    if can_hl {
        entries.push(MenuEntry::Submenu {
            label: "Highlight".to_string(),
            items: vec![
                item(ID_HL_YELLOW, "Yellow".to_string(), false, true),
                item(ID_HL_GREEN, "Green".to_string(), false, true),
                item(ID_HL_BLUE, "Light blue".to_string(), false, true),
                item(ID_HL_PINK, "Pink".to_string(), false, true),
                item(ID_HL_RED, "Red".to_string(), false, true),
                MenuEntry::Separator,
                item(ID_HL_CUSTOM, "Custom color...".to_string(), false, true),
            ],
        });
    }
    entries.extend([
        MenuEntry::Separator,
        item(ID_ADD_NOTE, with_shortcut(keys, "Add note", Action::AddNote), false, state.context_has_page && state.supports_annotations),
        item(
            ID_CONTEXT_BOOKMARK,
            if state.context_page_bookmarked { "Remove bookmark" } else { "Add bookmark" }.to_string(),
            false,
            state.context_has_page,
        ),
        item(
            ID_CONTEXT_FAVOURITE,
            if state.context_page_favourite { "Remove from favourites" } else { "Add to favourites" }.to_string(),
            false,
            state.context_has_page,
        ),
        item(ID_SHOW_SIDEBAR_ITEMS, with_shortcut(keys, "Show bookmarks & favourites", Action::ShowSidebarItems), false, state.can_show_sidebar_items),
    ]);
    entries
}

pub fn build_sidebar_context_entries(can_rename: bool, can_delete: bool, keys: &[(KeyDesc, Action)]) -> Vec<MenuEntry> {
    vec![
        item(ID_RENAME_ITEM, with_shortcut(keys, "Rename", Action::RenameItem), false, can_rename),
        item(ID_DELETE_SIDEBAR_ITEM, with_shortcut(keys, "Delete", Action::DeleteAnnotation), false, can_delete),
    ]
}

pub fn action_from_id(id: u32) -> Option<MenuAction> {
    match id as u16 {
        ID_OPEN => Some(MenuAction::Open),
        ID_SAVE => Some(MenuAction::Save),
        ID_SAVE_AS => Some(MenuAction::SaveAs),
        ID_EXTRACT_PAGES => Some(MenuAction::ExtractPages),
        ID_PRINT => Some(MenuAction::Print),
        ID_CLOSE_TAB => Some(MenuAction::CloseTab),
        ID_EXIT => Some(MenuAction::Exit),
        ID_FIT_WIDTH => Some(MenuAction::FitWidth),
        ID_FIT_PAGE => Some(MenuAction::FitPage),
        ID_ROTATE_LEFT => Some(MenuAction::RotateLeft),
        ID_ROTATE_RIGHT => Some(MenuAction::RotateRight),
        ID_FIND => Some(MenuAction::Find),
        ID_FIND_NEXT => Some(MenuAction::FindNext),
        ID_FIND_PREV => Some(MenuAction::FindPrev),
        ID_COPY => Some(MenuAction::Copy),
        ID_CHANGE_COLOR => Some(MenuAction::ChangeAnnotColor),
        ID_DELETE_ANNOT => Some(MenuAction::DeleteAnnotation),
        ID_CUSTOM_COLOR => Some(MenuAction::AnnotCustomColor),
        ID_CONTINUOUS => Some(MenuAction::ToggleContinuous),
        ID_BOOK_VIEW => Some(MenuAction::ToggleBookView),
        ID_COVER_ALONE => Some(MenuAction::ToggleCoverAlone),
        ID_TOOLBAR => Some(MenuAction::ToggleToolbar),
        ID_SIDEBAR => Some(MenuAction::ToggleSidebar),
        ID_TOGGLE_BOOKMARK => Some(MenuAction::ToggleBookmark),
        ID_TOGGLE_FAVOURITE => Some(MenuAction::ToggleFavourite),
        ID_RENAME_ITEM => Some(MenuAction::RenameSidebarItem),
        ID_DELETE_SIDEBAR_ITEM => Some(MenuAction::DeleteSidebarItem),
        ID_SHOW_SIDEBAR_ITEMS => Some(MenuAction::ShowSidebarItems),
        ID_FAVOURITES_ALL => Some(MenuAction::ShowAllFavourites),
        ID_CONTEXT_BOOKMARK => Some(MenuAction::ContextBookmark),
        ID_CONTEXT_FAVOURITE => Some(MenuAction::ContextFavourite),
        ID_MARKER => Some(MenuAction::ToggleMarker),
        ID_MARKER_PANEL => Some(MenuAction::OpenMarkerPanel),
        ID_PEN => Some(MenuAction::TogglePen),
        ID_PEN_PANEL => Some(MenuAction::OpenPenPanel),
        ID_FOCUS_PAGE_BOX => Some(MenuAction::FocusPageBox),
        ID_PREV_PAGE => Some(MenuAction::PrevPage),
        ID_NEXT_PAGE => Some(MenuAction::NextPage),
        ID_CLEAR_RECENT => Some(MenuAction::ClearRecent),
        ID_EDIT_SAVED_MARKS => Some(MenuAction::ToggleEditSavedMarks),
        ID_SHORTCUTS => Some(MenuAction::ShowShortcuts),
        ID_SETTINGS => Some(MenuAction::ShowSettings),
        ID_MANUAL => Some(MenuAction::OpenManual),
        ID_SEARCH_BROWSER => Some(MenuAction::SearchInBrowser),
        ID_HL_YELLOW => Some(MenuAction::HighlightSelection(Color::rgb(255, 235, 59))),
        ID_HL_GREEN => Some(MenuAction::HighlightSelection(Color::rgb(129, 230, 110))),
        ID_HL_BLUE => Some(MenuAction::HighlightSelection(Color::rgb(128, 216, 255))),
        ID_HL_PINK => Some(MenuAction::HighlightSelection(Color::rgb(244, 143, 177))),
        ID_HL_RED => Some(MenuAction::HighlightSelection(Color::rgb(239, 83, 80))),
        ID_HL_CUSTOM => Some(MenuAction::HighlightSelectionCustom),
        ID_TOGGLE_LIGHT_UI => Some(MenuAction::ToggleLightUi),
        ID_UI_DARK => Some(MenuAction::SetUiTheme(false)),
        ID_UI_LIGHT => Some(MenuAction::SetUiTheme(true)),
        ID_PAGE_NORMAL => Some(MenuAction::SetPageTheme(crate::lastpos::ReadingMode::Normal)),
        ID_PAGE_DARK => Some(MenuAction::SetPageTheme(crate::lastpos::ReadingMode::Dark)),
        ID_PAGE_SEPIA => Some(MenuAction::SetPageTheme(crate::lastpos::ReadingMode::Sepia)),
        ID_EXPORT_ANNOTS => Some(MenuAction::ExportAnnotations),
        ID_THUMB_GRID => Some(MenuAction::ToggleThumbnailGrid),
        ID_SPLIT_VIEW => Some(MenuAction::ToggleSplitView),
        ID_SPLIT_OPEN_FILE => Some(MenuAction::SplitOpenFile),
        ID_SPLIT_CLOSE => Some(MenuAction::CloseSplitView),
        ID_RELOAD => Some(MenuAction::Reload),
        ID_ADD_NOTE => Some(MenuAction::AddNote),
        ID_WRAP_LINES => Some(MenuAction::ToggleWrapLines),
        ID_SERIF_FONT => Some(MenuAction::ToggleSerifFont),
        ID_TEXT_SMALLER => Some(MenuAction::TextSizeSmaller),
        ID_TEXT_LARGER => Some(MenuAction::TextSizeLarger),
        ID_TEXT_RESET => Some(MenuAction::TextSizeReset),
        n if (ID_RECENT_BASE..ID_RECENT_BASE + 10).contains(&n) => Some(MenuAction::OpenRecent((n - ID_RECENT_BASE) as usize)),
        n if (ID_TEXT_SIZE_BASE..ID_TEXT_SIZE_BASE + TEXT_SIZE_PRESETS.len() as u16).contains(&n) => {
            TEXT_SIZE_PRESETS.get((n - ID_TEXT_SIZE_BASE) as usize).copied().map(MenuAction::TextSizePt)
        }
        n if (ID_COLOR_BASE..ID_COLOR_BASE + PRESET_COLORS.len() as u16).contains(&n) => {
            PRESET_COLORS.get((n - ID_COLOR_BASE) as usize).map(|(_, c)| MenuAction::AnnotColor(*c))
        }
        n if n >= ID_ZOOM_BASE => {
            ZOOM_LEVELS.get((n - ID_ZOOM_BASE) as usize).copied().map(MenuAction::ZoomPercent)
        }
        _ => None,
    }
}

/// Show the Windows color chooser dialog initialized to `initial`.
pub fn choose_color_dialog(window: &Window, initial: Color) -> Option<Color> {
    let hwnd = hwnd_from_window(window)?;
    let mut cust = CUSTOM_COLORS.lock().ok()?;
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd,
        rgbResult: initial.to_colorref(),
        lpCustColors: cust.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN,
        ..CHOOSECOLORW::default()
    };
    // Show the native Windows ChooseColor dialog for custom annotation colors.
    let ok = unsafe { ChooseColorW(&mut cc) };
    (ok != 0).then(|| Color::from_colorref(cc.rgbResult))
}

/// Ask whether to save changes before closing a dirty tab.
pub fn confirm_close_dirty(window: &Window, title: &str) -> CloseConfirm {
    let Some(hwnd) = hwnd_from_window(window) else {
        return CloseConfirm::Discard;
    };
    let text = wide_z(&format!("Save changes to {title}?"));
    let caption = wide_z("OharaPDF");
    // Show a native Yes/No/Cancel confirmation box before closing an unsaved tab.
    let res = unsafe { MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), MB_YESNOCANCEL | MB_ICONQUESTION) };
    match res {
        IDYES => CloseConfirm::Save,
        IDNO => CloseConfirm::Discard,
        _ => CloseConfirm::Cancel,
    }
}

/// Ask whether to restore unsaved marks saved by crash recovery.
pub fn confirm_restore_recovery(window: Option<&Window>) -> bool {
    let hwnd = window.and_then(hwnd_from_window).unwrap_or(std::ptr::null_mut());
    let text = wide_z("Restore unsaved marks from the last session?\n\nYes = Restore, No = Discard");
    let caption = wide_z("OharaPDF");
    // Show a native confirmation box before applying crash recovery marks.
    let res = unsafe { MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), MB_YESNO) };
    res == IDYES
}

/// Show an error message box to the user.
pub fn show_error_dialog(window: &Window, msg: &str) {
    let Some(hwnd) = hwnd_from_window(window) else { return };
    let text = wide_z(msg);
    let caption = wide_z("OharaPDF");
    // Show a native modal error box describing why saving failed.
    unsafe {
        let _ = MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

/// Ask whether the user wants to use Save As when the target file cannot be written.
pub fn ask_save_as_instead(window: &Window, msg: &str) -> bool {
    let Some(hwnd) = hwnd_from_window(window) else { return false };
    let text = wide_z(&format!("{msg}\n\nDo you want to save a copy using \"Save as...\"?"));
    let caption = wide_z("OharaPDF");
    // Prompt the user to choose a new destination when overwriting is blocked.
    let res = unsafe { MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), MB_YESNO | MB_ICONWARNING) };
    res == IDYES
}

/// Ask whether the user wants to set OharaPDF as their default reader.
pub fn ask_default_reader(window: &Window) -> bool {
    let Some(hwnd) = hwnd_from_window(window) else { return false };
    let text = wide_z(
        "Would you like to set OharaPDF as your default reader for PDF and e-book files?\n\nYou can also change this anytime in Windows Settings > Apps > Default apps.",
    );
    let caption = wide_z("OharaPDF");
    let res = unsafe { MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), MB_YESNO) };
    res == IDYES
}

/// Atomically replace `dst` with `src` using Win32 `MoveFileExW`.
pub fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), String> {
    let src_w = os_wide_z(src.as_os_str());
    let dst_w = os_wide_z(dst.as_os_str());
    // Replace the destination file atomically and flush through disk buffers.
    let ok = unsafe {
        MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!("Could not replace file: {err}"));
    }
    Ok(())
}

/// Show native Save As dialog pre-filled with `current_path`'s folder and file name.
pub fn save_pdf_dialog(window: &Window, current_path: &Path) -> Option<PathBuf> {
    let hwnd = hwnd_from_window(window)?;
    let filter: Vec<u16> = "PDF files (*.pdf)\0*.pdf\0All files (*.*)\0*.*\0\0".encode_utf16().collect();
    let def_ext = wide_z("pdf");
    let mut file_buf = vec![0u16; 1024];
    if let Some(name) = current_path.file_name() {
        let w: Vec<u16> = name.encode_wide().collect();
        let n = w.len().min(file_buf.len() - 1);
        file_buf[..n].copy_from_slice(&w[..n]);
    }
    let init_dir = current_path.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| os_wide_z(p.as_os_str()));

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: file_buf.as_mut_ptr(),
        nMaxFile: file_buf.len() as u32,
        lpstrInitialDir: init_dir.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        lpstrDefExt: def_ext.as_ptr(),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..OPENFILENAMEW::default()
    };

    // Show the native Windows Save File dialog for the owner window.
    let ok = unsafe { GetSaveFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(PathBuf::from(OsString::from_wide(&file_buf[..len])))
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn os_wide_z(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Open Windows Default Apps settings so the user can set OharaPDF as default reader.
pub fn open_default_apps_settings(window: Option<&Window>) {
    let hwnd = window.and_then(hwnd_from_window).unwrap_or(std::ptr::null_mut());
    let op = wide_z("open");
    let target = wide_z("ms-settings:defaultapps");
    unsafe {
        let _ = ShellExecuteW(
            hwnd,
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Open an external `http://`, `https://`, or `mailto:` URL in the user's default application.
pub fn open_external_url(window: Option<&Window>, url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
        return Err("Blocked unsupported link scheme.".to_string());
    }
    let hwnd = window.and_then(hwnd_from_window).unwrap_or(std::ptr::null_mut());
    let op = wide_z("open");
    let target = wide_z(trimmed);
    // Launch only verified http/https/mailto URLs via the Windows shell.
    let rc = unsafe {
        ShellExecuteW(
            hwnd,
            op.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (rc as isize) <= 32 {
        return Err(format!("Could not open link: {trimmed}"));
    }
    Ok(())
}

pub fn open_pdf_dialog(window: &Window) -> Option<PathBuf> {
    let hwnd = hwnd_from_window(window)?;
    let filter: Vec<u16> = concat!(
        "All supported files (*.pdf;*.epub;*.mobi;*.xps;*.oxps;*.cbz;*.jxl;*.heic;*.heif;*.md;*.markdown;*.txt;*.log;*.nfo;*.png;*.jpg;*.jpeg;*.jfif;*.gif;*.bmp;*.webp;*.tif;*.tiff;*.ico)\0",
        "*.pdf;*.epub;*.mobi;*.xps;*.oxps;*.cbz;*.jxl;*.heic;*.heif;*.md;*.markdown;*.txt;*.log;*.nfo;*.png;*.jpg;*.jpeg;*.jfif;*.gif;*.bmp;*.webp;*.tif;*.tiff;*.ico\0",
        "PDF files (*.pdf)\0*.pdf\0",
        "E-books (*.epub;*.mobi)\0*.epub;*.mobi\0",
        "XPS documents (*.xps;*.oxps)\0*.xps;*.oxps\0",
        "Comic books (*.cbz)\0*.cbz\0",
        "JPEG XL / HEIC (*.jxl;*.heic;*.heif)\0*.jxl;*.heic;*.heif\0",
        "Markdown files (*.md;*.markdown)\0*.md;*.markdown\0",
        "Text files (*.txt;*.log;*.nfo)\0*.txt;*.log;*.nfo\0",
        "Pictures (*.png;*.jpg;*.jpeg;*.jfif;*.gif;*.bmp;*.webp;*.tif;*.tiff;*.ico)\0",
        "*.png;*.jpg;*.jpeg;*.jfif;*.gif;*.bmp;*.webp;*.tif;*.tiff;*.ico\0",
        "All files (*.*)\0*.*\0\0"
    )
    .encode_utf16()
    .collect();
    let mut file_buf = vec![0u16; 1024];

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: file_buf.as_mut_ptr(),
        nMaxFile: file_buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..OPENFILENAMEW::default()
    };

    // Show the native Windows Open File dialog for the owner window.
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    Some(PathBuf::from(OsString::from_wide(&file_buf[..len])))
}

pub(crate) fn hwnd_from_window(window: &Window) -> Option<HWND> {
    let handle = window.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

fn split_label(label: &str) -> (&str, Option<&str>) {
    match label.split_once('\t') {
        Some((left, right)) => (left, Some(right)),
        None => (label, None),
    }
}

fn panel_matches_submenu(panel: &MenuPanel, items: &[MenuEntry]) -> bool {
    if panel.entries.len() != items.len() {
        return false;
    }
    panel.entries.iter().zip(items.iter()).all(|(a, b)| match (a, b) {
        (MenuEntry::Separator, MenuEntry::Separator) => true,
        (MenuEntry::Item { id: x, .. }, MenuEntry::Item { id: y, .. }) => x == y,
        (MenuEntry::Submenu { label: x, .. }, MenuEntry::Submenu { label: y, .. }) => x == y,
        _ => false,
    })
}

fn is_selectable(entry: &MenuEntry) -> bool {
    matches!(entry, MenuEntry::Item { enabled: true, .. } | MenuEntry::Submenu { .. })
}

fn selectable_row(entries: &[MenuEntry], row: usize) -> Option<usize> {
    entries.get(row).filter(|e| is_selectable(e)).map(|_| row)
}

fn next_selectable(entries: &[MenuEntry], current: Option<usize>, dir: i32) -> Option<usize> {
    let len = entries.len();
    if len == 0 || !entries.iter().any(is_selectable) {
        return None;
    }
    let start = match current {
        Some(idx) => idx,
        None => return if dir >= 0 { (0..len).find(|&i| is_selectable(&entries[i])) } else { (0..len).rfind(|&i| is_selectable(&entries[i])) },
    };
    let step = if dir >= 0 { 1 } else { len - 1 };
    let mut idx = start;
    for _ in 0..len {
        idx = (idx + step) % len;
        if is_selectable(&entries[idx]) {
            return Some(idx);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_panel(
    entries: Vec<MenuEntry>,
    anchor_x: i32,
    anchor_y: i32,
    win_w: u32,
    win_h: u32,
    scale: f64,
    mut text: Option<&mut TextRenderer>,
    flip_y: bool,
) -> MenuPanel {
    let px = (FONT_PX * scale) as f32;
    let check_pad = (CHECK_PAD_PX * scale).round() as u32;
    let right_pad = (RIGHT_PAD_PX * scale).round() as u32;
    let gap = (SHORTCUT_GAP_PX * scale).round() as u32;
    let pad_y = (PAD_Y_PX * scale).round() as u32;
    let row_h = (ROW_H_PX * scale).round() as u32;
    let sep_h = (SEP_H_PX * scale).round() as u32;

    let mut max_w = (MIN_MENU_W_PX * scale).round() as u32;
    let mut total_h = pad_y * 2;
    for entry in &entries {
        match entry {
            MenuEntry::Separator => total_h += sep_h,
            MenuEntry::Item { label, .. } | MenuEntry::Submenu { label, .. } => {
                let (main_t, sc_t) = split_label(label);
                let lw = measure(text.as_deref_mut(), main_t, px, main_t.len() as u32 * 8);
                let rw = sc_t.map_or(0, |s| gap + measure(text.as_deref_mut(), s, px, s.len() as u32 * 8));
                max_w = max_w.max(check_pad + lw + rw + right_pad);
                total_h += row_h;
            }
        }
    }

    let x = anchor_x.clamp(0, win_w.saturating_sub(max_w) as i32) as u32;
    let max_y = win_h.saturating_sub(total_h) as i32;
    let y = if flip_y && anchor_y + total_h as i32 > win_h as i32 {
        (anchor_y - total_h as i32).clamp(0, max_y) as u32
    } else {
        anchor_y.clamp(0, max_y) as u32
    };

    let mut row_rects = Vec::with_capacity(entries.len());
    let mut cy = y + pad_y;
    for entry in &entries {
        let h = if matches!(entry, MenuEntry::Separator) { sep_h } else { row_h };
        row_rects.push(RectPx { x: x + 1, y: cy, w: max_w.saturating_sub(2), h });
        cy += h;
    }

    MenuPanel { entries, rect: RectPx { x, y, w: max_w, h: total_h }, row_rects, selected: None }
}

fn build_submenu_panel(
    parent: &MenuPanel,
    row: usize,
    items: Vec<MenuEntry>,
    win_w: u32,
    win_h: u32,
    scale: f64,
    text: Option<&mut TextRenderer>,
) -> MenuPanel {
    let pad_y = (PAD_Y_PX * scale).round() as u32;
    let row_y = parent.row_rects.get(row).map_or(parent.rect.y, |r| r.y);
    let mut sub = build_panel(items, 0, row_y.saturating_sub(pad_y) as i32, win_w, win_h, scale, text, false);
    let right_x = parent.rect.x + parent.rect.w.saturating_sub(2);
    let sub_x = if right_x + sub.rect.w <= win_w {
        right_x
    } else {
        parent.rect.x.saturating_sub(sub.rect.w.saturating_sub(2))
    };
    let dx = sub_x as i32 - sub.rect.x as i32;
    sub.rect.x = sub_x;
    for r in &mut sub.row_rects {
        r.x = (r.x as i32 + dx).max(0) as u32;
    }
    sub
}

fn measure(text: Option<&mut TextRenderer>, s: &str, px: f32, fallback: u32) -> u32 {
    text.map_or(fallback, |tr| tr.measure_text(s, px).0)
}

fn draw_panel(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    panel: &MenuPanel,
    mut text: Option<&mut TextRenderer>,
) {
    let r = panel.rect;
    let light = crate::tabbar::is_light_ui();
    let m_bg = if light { 0x00FF_FFFF } else { MENU_BG };
    let m_border = if light { 0x00CF_D4DC } else { MENU_BORDER };
    crate::toolpanel::fill_rounded_rect_border(buf, win_w, win_h, r, (6.0 * scale) as f32, m_bg, m_border);

    let px = (FONT_PX * scale) as f32;
    let check_pad = (CHECK_PAD_PX * scale).round() as u32;
    let right_pad = (RIGHT_PAD_PX * scale).round() as u32;
    for (idx, (entry, rr)) in panel.entries.iter().zip(&panel.row_rects).enumerate() {
        draw_row(buf, win_w, win_h, scale, px, check_pad, right_pad, entry, *rr, panel.selected == Some(idx), text.as_deref_mut());
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    px: f32,
    check_pad: u32,
    right_pad: u32,
    entry: &MenuEntry,
    rr: RectPx,
    selected: bool,
    mut text: Option<&mut TextRenderer>,
) {
    match entry {
        MenuEntry::Separator => {
            let line_y = rr.y + rr.h / 2;
            fill_rect(buf, win_w, win_h, rr.x + 6, line_y, rr.w.saturating_sub(12), 1, MENU_SEP);
        }
        MenuEntry::Item { label, checked, enabled, swatch, .. } => {
            if selected && *enabled {
                fill_rect(buf, win_w, win_h, rr.x + 2, rr.y, rr.w.saturating_sub(4), rr.h, MENU_HOVER_BG);
            }
            let color = if *enabled { MENU_TEXT } else { MENU_DISABLED };
            if let Some(rgb) = swatch {
                draw_swatch(buf, win_w, win_h, rr, scale, check_pad, *rgb, *checked);
            } else if *checked {
                draw_check(buf, win_w, win_h, rr, scale, check_pad, color);
            }
            draw_row_labels(buf, win_w, win_h, px, check_pad, right_pad, label, rr, color, *enabled, text.as_deref_mut());
        }
        MenuEntry::Submenu { label, .. } => {
            if selected {
                fill_rect(buf, win_w, win_h, rr.x + 2, rr.y, rr.w.saturating_sub(4), rr.h, MENU_HOVER_BG);
            }
            draw_row_labels(buf, win_w, win_h, px, check_pad, right_pad, label, rr, MENU_TEXT, true, text);
            draw_submenu_arrow(buf, win_w, win_h, rr, scale, right_pad, MENU_TEXT);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_row_labels(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    px: f32,
    check_pad: u32,
    right_pad: u32,
    label: &str,
    rr: RectPx,
    _color: u32,
    enabled: bool,
    mut text: Option<&mut TextRenderer>,
) {
    let Some(tr) = text.as_deref_mut() else { return };
    let (main_t, sc_t) = split_label(label);
    let tx = (rr.x + check_pad) as i32;
    let tw = rr.w.saturating_sub(check_pad + 8);
    let light = crate::tabbar::is_light_ui();
    let color = if !enabled {
        if light { 0x00A0_A6B0 } else { MENU_DISABLED }
    } else {
        if light { 0x001F_2329 } else { MENU_TEXT }
    };
    tr.draw_text_in_rect(buf, win_w, win_h, tx, rr.y as i32, tw, rr.h, main_t, px, color, false, false);

    if let Some(sc) = sc_t {
        let (sc_w, _) = tr.measure_text(sc, px);
        let sx = (rr.x + rr.w).saturating_sub(right_pad / 2 + sc_w) as i32;
        let sc_col = if enabled {
            if light { 0x0064_6B78 } else { MENU_SHORTCUT }
        } else if light {
            0x00A0_A6B0
        } else {
            MENU_DISABLED
        };
        tr.draw_text_in_rect(buf, win_w, win_h, sx, rr.y as i32, sc_w + 2, rr.h, sc, px, sc_col, false, false);
    }
}

fn draw_swatch(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    rr: RectPx,
    scale: f64,
    check_pad: u32,
    rgb: u32,
    checked: bool,
) {
    let sz = (12.0 * scale).round().max(8.0) as u32;
    let sx = rr.x + check_pad.saturating_sub(sz) / 2;
    let sy = rr.y + rr.h.saturating_sub(sz) / 2;
    let border = if checked { 0x00FF_FFFF } else { 0x0055_5555 };
    fill_rect(buf, win_w, win_h, sx, sy, sz, sz, border);
    if sz > 2 {
        fill_rect(buf, win_w, win_h, sx + 1, sy + 1, sz - 2, sz - 2, rgb);
    }
}

fn draw_check(buf: &mut [u32], win_w: u32, win_h: u32, rr: RectPx, scale: f64, check_pad: u32, color: u32) {
    let sz = (12.0 * scale).round().max(8.0) as u32;
    let check_r = RectPx {
        x: rr.x + check_pad.saturating_sub(sz) / 2,
        y: rr.y + rr.h.saturating_sub(sz) / 2,
        w: sz,
        h: sz,
    };
    icons::draw_aa_checkmark(buf, win_w, win_h, check_r, scale, color);
}

fn draw_submenu_arrow(buf: &mut [u32], win_w: u32, win_h: u32, rr: RectPx, scale: f64, right_pad: u32, color: u32) {
    let hh = (4.0 * scale as f32).max(3.0);
    let base_x = (rr.x + rr.w) as f32 - right_pad as f32 * 0.5 - hh * 0.35;
    let cy = rr.y as f32 + rr.h as f32 * 0.5;
    icons::draw_aa_triangle(
        buf,
        win_w,
        win_h,
        None,
        (base_x, cy - hh),
        (base_x, cy + hh),
        (base_x + hh * 1.1, cy),
        color,
    );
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

    fn base_state() -> MenuState {
        MenuState {
            has_doc: true,
            supports_text: true,
            supports_annotations: true,
            is_dirty: false,
            zoom_percent: 100,
            continuous: true,
            book_view: false,
            cover_alone: true,
            show_toolbar: true,
            sidebar_open: false,
            can_toggle_sidebar: true,
            can_show_sidebar_items: true,
            is_bookmarked: false,
            is_favourite: false,
            context_has_page: true,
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
            edit_saved_marks: false,
            is_flowing: false,
            is_monospace: false,
            wrap_lines: true,
            serif_font: false,
            text_size_pt: 10,
            reading_mode: crate::lastpos::ReadingMode::Normal,
            recent_files: Vec::new(),
        }
    }

    #[test]
    fn context_menu_matches_page_selection_and_annot_states() {
        let keys = keys::default_table();
        let mut st = base_state();
        let plain = build_context_entries(&st, &keys);
        assert_eq!(plain.len(), 7);
        assert!(matches!(&plain[0], MenuEntry::Item { label, enabled: false, .. } if label == "Copy\tCtrl+C"));
        assert!(matches!(&plain[1], MenuEntry::Item { label, enabled: false, .. } if label == "Search in browser\tCtrl+Shift+B"));
        assert!(matches!(plain[2], MenuEntry::Separator));
        assert!(matches!(&plain[3], MenuEntry::Item { label, enabled: true, .. } if label == "Add note\tCtrl+Shift+N"));
        assert!(matches!(&plain[4], MenuEntry::Item { label, enabled: true, .. } if label == "Add bookmark"));
        assert!(matches!(&plain[5], MenuEntry::Item { label, enabled: true, .. } if label == "Add to favourites"));
        assert!(matches!(&plain[6], MenuEntry::Item { label, enabled: true, .. } if label == "Show bookmarks & favourites"));

        st.has_selection = true;
        st.context_page_bookmarked = true;
        st.context_page_favourite = true;
        let with_sel = build_context_entries(&st, &keys);
        assert_eq!(with_sel.len(), 7);
        assert!(matches!(&with_sel[0], MenuEntry::Item { label, enabled: true, .. } if label == "Copy\tCtrl+C"));
        assert!(matches!(&with_sel[1], MenuEntry::Item { label, enabled: true, .. } if label == "Search in browser\tCtrl+Shift+B"));
        assert!(matches!(&with_sel[4], MenuEntry::Item { label, .. } if label == "Remove bookmark"));
        assert!(matches!(&with_sel[5], MenuEntry::Item { label, .. } if label == "Remove from favourites"));

        st.over_annot = true;
        st.has_selection = false;
        let on_annot = build_context_entries(&st, &keys);
        assert_eq!(on_annot.len(), 2);
        assert!(matches!(&on_annot[0], MenuEntry::Item { label, .. } if label == "Change color..."));
        assert!(matches!(&on_annot[1], MenuEntry::Item { label, .. } if label.starts_with("Delete\t")));

        st.over_annot_has_text = true;
        let on_hl = build_context_entries(&st, &keys);
        assert_eq!(on_hl.len(), 5);
        assert!(matches!(&on_hl[0], MenuEntry::Item { label, enabled: true, .. } if label == "Copy\tCtrl+C"));
        assert!(matches!(&on_hl[1], MenuEntry::Item { label, enabled: true, .. } if label == "Search in browser\tCtrl+Shift+B"));
        assert!(matches!(on_hl[2], MenuEntry::Separator));
        assert!(matches!(&on_hl[3], MenuEntry::Item { label, .. } if label == "Change color..."));
        assert!(matches!(&on_hl[4], MenuEntry::Item { label, .. } if label.starts_with("Delete\t")));
    }

    #[test]
    fn file_menu_includes_recent_prefs_and_print() {
        let keys = keys::default_table();
        let mut st = base_state();
        st.recent_files = vec![PathBuf::from(r"C:\docs\one.pdf"), PathBuf::from(r"C:\docs\two.md")];
        let entries = build_main_entries(&st, &keys);
        let MenuEntry::Submenu { items, .. } = &entries[0] else { panic!("expected File submenu") };
        assert!(items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_PRINT, label, enabled: true, .. } if label == "Print...\tCtrl+P")));
        assert!(items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_RELOAD, label, enabled: true, .. } if label == "Reload\tF5")));
        assert!(items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_EXTRACT_PAGES, label, enabled: true, .. } if label == "Extract pages (PDF)...\tCtrl+Shift+E")));
        assert!(!items.iter().any(|e| matches!(
            e,
            MenuEntry::Item { label, .. } | MenuEntry::Submenu { label, .. }
            if label.contains("Remember") || label.contains("reading position") || label.contains("Reopen") || label.contains("session")
        )));
        assert!(!items.windows(2).any(|w| matches!((&w[0], &w[1]), (MenuEntry::Separator, MenuEntry::Separator))));
        let n = items.len();
        assert!(n >= 4);
        assert!(matches!(&items[n - 4], MenuEntry::Item { id: ID_PRINT, .. }));
        assert!(matches!(&items[n - 3], MenuEntry::Separator));
        assert!(matches!(&items[n - 2], MenuEntry::Item { id: ID_CLOSE_TAB, .. }));
        assert!(matches!(&items[n - 1], MenuEntry::Item { id: ID_EXIT, .. }));
        let Some(MenuEntry::Submenu { items: rec, .. }) = items.iter().find(|e| matches!(e, MenuEntry::Submenu { label, .. } if label == "Open recent")) else {
            panic!("expected Open recent submenu");
        };
        assert!(matches!(&rec[0], MenuEntry::Item { label, enabled: true, .. } if label == "one.pdf"));
        assert!(matches!(&rec[1], MenuEntry::Item { label, enabled: true, .. } if label == "two.md"));
        st.has_doc = false;
        let entries_no_doc = build_main_entries(&st, &keys);
        let MenuEntry::Submenu { items, .. } = &entries_no_doc[0] else { panic!("expected File submenu") };
        assert!(items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_PRINT, label, enabled: false, .. } if label == "Print...\tCtrl+P")));
        assert!(items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_EXTRACT_PAGES, label, enabled: false, .. } if label == "Extract pages (PDF)...\tCtrl+Shift+E")));
    }

    #[test]
    fn view_and_tools_menus_preserve_order_rules_and_no_duplicates() {
        use std::collections::HashSet;
        let keys = keys::default_table();
        let mut st = base_state();
        st.book_view = true;
        st.cover_alone = true;
        st.edit_saved_marks = true;
        let entries = build_main_entries(&st, &keys);
        assert_eq!(entries.len(), 8);
        assert!(matches!(&entries[0], MenuEntry::Submenu { label, .. } if label == "File"));
        let MenuEntry::Submenu { label: vl, items: v_items } = &entries[1] else { panic!("expected View") };
        assert_eq!(vl, "View");
        let MenuEntry::Submenu { label: gl, items: g_items } = &entries[2] else { panic!("expected Jump To") };
        assert_eq!(gl, "Jump To");
        let MenuEntry::Submenu { label: al, items: a_items } = &entries[3] else { panic!("expected Annotate") };
        assert_eq!(al, "Annotate");
        let MenuEntry::Submenu { label: bl, items: b_items } = &entries[4] else { panic!("expected Bookmarks & Favourites") };
        assert_eq!(bl, "Bookmarks & Favourites");
        assert!(matches!(entries[5], MenuEntry::Separator));
        assert!(matches!(&entries[6], MenuEntry::Item { id: ID_SETTINGS, label, enabled: true, .. } if label == "Settings...\tCtrl+,"));
        assert!(matches!(&entries[7], MenuEntry::Item { id: ID_SHORTCUTS, label, enabled: true, .. } if label == "Keyboard shortcuts...\tF1"));

        fn labels_of(items: &[MenuEntry]) -> Vec<&str> {
            items.iter().map(|e| match e {
                MenuEntry::Separator => "---",
                MenuEntry::Item { label, .. } | MenuEntry::Submenu { label, .. } => label.as_str(),
            }).collect()
        }

        assert_eq!(
            labels_of(v_items),
            vec![
                "Fit width\tCtrl+1", "Fit page\tCtrl+2", "---",
                "Continuous scroll\tV", "Book view\tB", "Cover page alone", "Split view", "---",
                "Rotate left\tL", "Rotate right\tR", "---",
                "Show toolbar\tF8", "Bookmarks sidebar\tF9",
            ]
        );
        let Some(MenuEntry::Submenu { items: sv_items, .. }) =
            v_items.iter().find(|e| matches!(e, MenuEntry::Submenu { label, .. } if label == "Split view"))
        else {
            panic!("expected Split view submenu");
        };
        assert_eq!(labels_of(sv_items), vec!["Same file (side by side)", "Open another file...", "---", "Close split view"]);

        assert_eq!(
            labels_of(g_items),
            vec![
                "Go to page...\tCtrl+G", "Page grid", "Previous page\tLeft", "Next page\tRight", "---",
                "Find...\tCtrl+F", "Find next\tF3", "Find previous\tShift+F3", "Search in browser\tCtrl+Shift+B",
            ]
        );
        assert_eq!(
            labels_of(a_items),
            vec![
                "Marker\tM", "Pen\tD", "Add note\tCtrl+Shift+N", "---",
                "Edit saved marks", "Export annotations...",
            ]
        );
        assert_eq!(
            labels_of(b_items),
            vec!["Edit Bookmark\tCtrl+D", "Edit Favourite\tCtrl+Shift+D", "---", "Favourites (all files)"]
        );

        // No duplicate item IDs across View, Jump To, Annotate, Bookmarks & Favourites.
        let mut seen_ids = HashSet::new();
        for e in v_items.iter().chain(g_items).chain(a_items).chain(b_items) {
            if let MenuEntry::Item { id, .. } = e {
                assert!(seen_ids.insert(*id), "Duplicate menu ID {id}");
            }
        }
        assert!(a_items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_EDIT_SAVED_MARKS, checked: true, enabled: true, .. })));

        // Picture mode: Marker, Pen, Add note, Find/Next/Prev, Edit saved marks disabled; Favourites (all files) stays enabled.
        st.supports_annotations = false;
        st.supports_text = false;
        st.can_toggle_sidebar = false;
        let pic_entries = build_main_entries(&st, &keys);
        let MenuEntry::Submenu { items: pv, .. } = &pic_entries[1] else { panic!("expected View") };
        let MenuEntry::Submenu { items: pg, .. } = &pic_entries[2] else { panic!("expected Jump To") };
        let MenuEntry::Submenu { items: pa, .. } = &pic_entries[3] else { panic!("expected Annotate") };
        let MenuEntry::Submenu { items: pb, .. } = &pic_entries[4] else { panic!("expected Bookmarks & Favourites") };
        assert!(pv.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_SIDEBAR, enabled: false, .. })));
        for blocked in [ID_MARKER, ID_PEN, ID_ADD_NOTE, ID_EDIT_SAVED_MARKS] {
            assert!(pa.iter().any(|e| matches!(e, MenuEntry::Item { id, enabled: false, .. } if *id == blocked)));
        }
        for blocked in [ID_FIND, ID_FIND_NEXT, ID_FIND_PREV] {
            assert!(pg.iter().any(|e| matches!(e, MenuEntry::Item { id, enabled: false, .. } if *id == blocked)));
        }
        assert!(pb.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_FAVOURITES_ALL, enabled: true, .. })));

        // Flowing-document extras stay in View only.
        st.supports_text = true;
        st.is_flowing = true;
        st.is_monospace = true;
        let flow_entries = build_main_entries(&st, &keys);
        let MenuEntry::Submenu { items: f_items, .. } = &flow_entries[1] else { panic!("expected View") };
        assert!(f_items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_WRAP_LINES, checked: true, .. })));
        assert!(!f_items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_SERIF_FONT, .. })));
        assert!(f_items.iter().any(|e| matches!(e, MenuEntry::Submenu { label, .. } if label == "Text size")));

        st.is_monospace = false;
        st.serif_font = true;
        let epub_entries = build_main_entries(&st, &keys);
        let MenuEntry::Submenu { items: e_items, .. } = &epub_entries[1] else { panic!("expected View") };
        assert!(e_items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_SERIF_FONT, checked: true, .. })));
        assert!(!e_items.iter().any(|e| matches!(e, MenuEntry::Item { id: ID_WRAP_LINES, .. })));
    }
}
