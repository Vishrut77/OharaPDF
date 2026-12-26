use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

/// All keyboard-triggerable viewer actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NextPage,
    PrevPage,
    FirstPage,
    LastPage,
    ScrollUp,
    ScrollDown,
    PageDown,
    PageUp,
    RotateLeft,
    RotateRight,
    ToggleWrapLines,
    TextSizeSmaller,
    TextSizeLarger,
    TextSizeReset,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    FitWidth,
    FitPage,
    FocusPageBox,
    ToggleToolbar,
    ToggleSidebar,
    ShowSidebarItems,
    ToggleBookmark,
    ToggleFavourite,
    RenameItem,
    ToggleContinuous,
    ToggleBookView,
    OpenFile,
    ClearRecent,
    ToggleRememberPosition,
    ToggleReopenSession,
    Save,
    SaveAs,
    ExtractPages,
    Print,
    CloseTab,
    Quit,
    NextTab,
    PrevTab,
    Find,
    FindNext,
    FindPrev,
    Copy,
    AnnotateHighlight,
    AnnotateUnderline,
    AnnotateStrikeOut,
    AnnotateSquiggly,
    ToggleMarker,
    TogglePen,
    ToggleEditSavedMarks,
    AddNote,
    DeleteAnnotation,
    Undo,
    Redo,
    Escape,
    ShowShortcuts,
    ShowSettings,
    SearchInBrowser,
    CycleReadingMode,
    ExportAnnotations,
    ToggleThumbnailGrid,
    ToggleSplitView,
    Reload,
}

/// Logical category header shown in the Keyboard Shortcuts panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionGroup {
    File,
    View,
    Navigation,
    Zoom,
    Search,
    MarksAndDrawing,
    Sidebar,
    Tabs,
}

impl ActionGroup {
    pub const ALL: [ActionGroup; 8] = [
        ActionGroup::File,
        ActionGroup::View,
        ActionGroup::Navigation,
        ActionGroup::Zoom,
        ActionGroup::Search,
        ActionGroup::MarksAndDrawing,
        ActionGroup::Sidebar,
        ActionGroup::Tabs,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            ActionGroup::File => "File",
            ActionGroup::View => "View",
            ActionGroup::Navigation => "Navigation",
            ActionGroup::Zoom => "Zoom",
            ActionGroup::Search => "Search",
            ActionGroup::MarksAndDrawing => "Marks and drawing",
            ActionGroup::Sidebar => "Sidebar",
            ActionGroup::Tabs => "Tabs",
        }
    }
}

/// Metadata pairing every `Action` with its group, persistent ID, and display name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionInfo {
    pub action: Action,
    pub id: &'static str,
    pub label: &'static str,
    pub group: ActionGroup,
}

/// Single authoritative list of all viewer actions for keymap storage and the shortcuts UI.
pub const ACTION_INFOS: &[ActionInfo] = &[
    ActionInfo { action: Action::OpenFile, id: "open_file", label: "Open file", group: ActionGroup::File },
    ActionInfo { action: Action::ClearRecent, id: "clear_recent", label: "Clear recent files", group: ActionGroup::File },
    ActionInfo { action: Action::ToggleRememberPosition, id: "toggle_remember_position", label: "Remember Last Reading Position", group: ActionGroup::File },
    ActionInfo { action: Action::ToggleReopenSession, id: "toggle_reopen_session", label: "Reopen Previous Session's Files on Startup", group: ActionGroup::File },
    ActionInfo { action: Action::Save, id: "save", label: "Save", group: ActionGroup::File },
    ActionInfo { action: Action::SaveAs, id: "save_as", label: "Save as", group: ActionGroup::File },
    ActionInfo { action: Action::ExtractPages, id: "extract_pages", label: "Extract pages", group: ActionGroup::File },
    ActionInfo { action: Action::Print, id: "print", label: "Print", group: ActionGroup::File },
    ActionInfo { action: Action::Copy, id: "copy", label: "Copy", group: ActionGroup::File },
    ActionInfo { action: Action::Quit, id: "quit", label: "Exit", group: ActionGroup::File },
    ActionInfo { action: Action::RotateLeft, id: "rotate_left", label: "Rotate left", group: ActionGroup::View },
    ActionInfo { action: Action::RotateRight, id: "rotate_right", label: "Rotate right", group: ActionGroup::View },
    ActionInfo { action: Action::ToggleWrapLines, id: "toggle_wrap_lines", label: "Wrap lines", group: ActionGroup::View },
    ActionInfo { action: Action::TextSizeSmaller, id: "text_size_smaller", label: "Text size smaller", group: ActionGroup::View },
    ActionInfo { action: Action::TextSizeLarger, id: "text_size_larger", label: "Text size larger", group: ActionGroup::View },
    ActionInfo { action: Action::TextSizeReset, id: "text_size_reset", label: "Text size reset", group: ActionGroup::View },
    ActionInfo { action: Action::ToggleContinuous, id: "toggle_continuous", label: "Continuous scroll", group: ActionGroup::View },
    ActionInfo { action: Action::ToggleBookView, id: "toggle_book_view", label: "Book view", group: ActionGroup::View },
    ActionInfo { action: Action::ToggleToolbar, id: "toggle_toolbar", label: "Show toolbar", group: ActionGroup::View },
    ActionInfo { action: Action::ShowShortcuts, id: "show_shortcuts", label: "Keyboard shortcuts", group: ActionGroup::View },
    ActionInfo { action: Action::ShowSettings, id: "show_settings", label: "Settings", group: ActionGroup::View },
    ActionInfo { action: Action::Escape, id: "escape", label: "Cancel / Close popup", group: ActionGroup::View },
    ActionInfo { action: Action::NextPage, id: "next_page", label: "Next page", group: ActionGroup::Navigation },
    ActionInfo { action: Action::PrevPage, id: "prev_page", label: "Previous page", group: ActionGroup::Navigation },
    ActionInfo { action: Action::FirstPage, id: "first_page", label: "First page", group: ActionGroup::Navigation },
    ActionInfo { action: Action::LastPage, id: "last_page", label: "Last page", group: ActionGroup::Navigation },
    ActionInfo { action: Action::ScrollUp, id: "scroll_up", label: "Scroll up", group: ActionGroup::Navigation },
    ActionInfo { action: Action::ScrollDown, id: "scroll_down", label: "Scroll down", group: ActionGroup::Navigation },
    ActionInfo { action: Action::PageDown, id: "page_down", label: "Page down", group: ActionGroup::Navigation },
    ActionInfo { action: Action::PageUp, id: "page_up", label: "Page up", group: ActionGroup::Navigation },
    ActionInfo { action: Action::FocusPageBox, id: "focus_page_box", label: "Go to page", group: ActionGroup::Navigation },
    ActionInfo { action: Action::ZoomIn, id: "zoom_in", label: "Zoom in", group: ActionGroup::Zoom },
    ActionInfo { action: Action::ZoomOut, id: "zoom_out", label: "Zoom out", group: ActionGroup::Zoom },
    ActionInfo { action: Action::ZoomReset, id: "zoom_reset", label: "Actual size", group: ActionGroup::Zoom },
    ActionInfo { action: Action::FitWidth, id: "fit_width", label: "Fit width", group: ActionGroup::Zoom },
    ActionInfo { action: Action::FitPage, id: "fit_page", label: "Fit page", group: ActionGroup::Zoom },
    ActionInfo { action: Action::Find, id: "find", label: "Find", group: ActionGroup::Search },
    ActionInfo { action: Action::FindNext, id: "find_next", label: "Find next", group: ActionGroup::Search },
    ActionInfo { action: Action::FindPrev, id: "find_prev", label: "Find previous", group: ActionGroup::Search },
    ActionInfo { action: Action::SearchInBrowser, id: "search_in_browser", label: "Search in browser", group: ActionGroup::Search },
    ActionInfo { action: Action::AnnotateHighlight, id: "annotate_highlight", label: "Highlight", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::AnnotateUnderline, id: "annotate_underline", label: "Underline", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::AnnotateStrikeOut, id: "annotate_strikeout", label: "Strike out", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::AnnotateSquiggly, id: "annotate_squiggly", label: "Squiggly", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::ToggleMarker, id: "toggle_marker", label: "Marker mode", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::TogglePen, id: "toggle_pen", label: "Pen mode", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::ToggleEditSavedMarks, id: "toggle_edit_saved_marks", label: "Edit saved marks", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::AddNote, id: "add_note", label: "Add note", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::DeleteAnnotation, id: "delete_annotation", label: "Delete mark or item", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::Undo, id: "undo", label: "Undo", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::Redo, id: "redo", label: "Redo", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::ToggleSidebar, id: "toggle_sidebar", label: "Show sidebar", group: ActionGroup::Sidebar },
    ActionInfo { action: Action::ShowSidebarItems, id: "show_sidebar_items", label: "Show bookmarks & favourites", group: ActionGroup::Sidebar },
    ActionInfo { action: Action::ToggleBookmark, id: "toggle_bookmark", label: "Edit Bookmark", group: ActionGroup::Sidebar },
    ActionInfo { action: Action::ToggleFavourite, id: "toggle_favourite", label: "Edit Favourite", group: ActionGroup::Sidebar },
    ActionInfo { action: Action::RenameItem, id: "rename_item", label: "Rename item", group: ActionGroup::Sidebar },
    ActionInfo { action: Action::NextTab, id: "next_tab", label: "Next tab", group: ActionGroup::Tabs },
    ActionInfo { action: Action::PrevTab, id: "prev_tab", label: "Previous tab", group: ActionGroup::Tabs },
    ActionInfo { action: Action::CloseTab, id: "close_tab", label: "Close tab", group: ActionGroup::Tabs },
    ActionInfo { action: Action::CycleReadingMode, id: "cycle_reading_mode", label: "Cycle theme", group: ActionGroup::View },
    ActionInfo { action: Action::ExportAnnotations, id: "export_annotations", label: "Export annotations", group: ActionGroup::MarksAndDrawing },
    ActionInfo { action: Action::ToggleThumbnailGrid, id: "toggle_thumbnail_grid", label: "Jump to", group: ActionGroup::View },
    ActionInfo { action: Action::ToggleSplitView, id: "toggle_split_view", label: "Split view", group: ActionGroup::View },
    ActionInfo { action: Action::Reload, id: "reload_file", label: "Reload", group: ActionGroup::File },
];

pub fn action_info(action: Action) -> &'static ActionInfo {
    for info in ACTION_INFOS {
        if info.action == action {
            return info;
        }
    }
    &ACTION_INFOS[0]
}

pub fn action_from_id(id: &str) -> Option<Action> {
    ACTION_INFOS.iter().find(|i| i.id == id).map(|i| i.action)
}

/// Logical mouse button that can be bound in key bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseBtn {
    Middle,
    Back,
    Forward,
}

impl MouseBtn {
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Middle => "Mouse Middle",
            Self::Back => "Mouse Back",
            Self::Forward => "Mouse Forward",
        }
    }

    pub const fn file_token(self) -> &'static str {
        match self {
            Self::Middle => "MouseMiddle",
            Self::Back => "MouseBack",
            Self::Forward => "MouseForward",
        }
    }
}

/// Logical key or mouse-button pattern independent of platform event state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyPattern {
    Named(NamedKey),
    Char(char),
    Plus,
    Minus,
    Zero,
    Mouse(MouseBtn),
}

/// Key combination description with explicit Ctrl, Shift, and Alt flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyDesc {
    pub key: KeyPattern,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyDesc {
    pub const fn new(key: KeyPattern, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self { key, ctrl, shift, alt }
    }

    /// Format this key combination as human-readable menu shortcut text.
    pub fn display_text(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        match self.key {
            KeyPattern::Char(c) => out.push(c.to_ascii_uppercase()),
            KeyPattern::Plus => out.push('+'),
            KeyPattern::Minus => out.push('-'),
            KeyPattern::Zero => out.push('0'),
            KeyPattern::Named(n) => out.push_str(named_label(n)),
            KeyPattern::Mouse(m) => out.push_str(m.display_label()),
        }
        out
    }

    /// Format this binding for persistent `keys.txt` storage (`MouseMiddle`, etc.).
    pub fn file_text(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        match self.key {
            KeyPattern::Char(c) => out.push(c.to_ascii_uppercase()),
            KeyPattern::Plus => out.push('+'),
            KeyPattern::Minus => out.push('-'),
            KeyPattern::Zero => out.push('0'),
            KeyPattern::Named(n) => out.push_str(named_label(n)),
            KeyPattern::Mouse(m) => out.push_str(m.file_token()),
        }
        out
    }
}

/// Build the default shortcut table (replaceable later by loading from a config file).
pub fn default_table() -> Vec<(KeyDesc, Action)> {
    let k = KeyDesc::new;
    vec![
        (k(KeyPattern::Named(NamedKey::F8), false, false, false), Action::ToggleToolbar),
        (k(KeyPattern::Named(NamedKey::F9), false, false, false), Action::ToggleSidebar),
        (k(KeyPattern::Named(NamedKey::F1), false, false, false), Action::ShowShortcuts),
        (k(KeyPattern::Char(','), true, false, false), Action::ShowSettings),
        (k(KeyPattern::Char('d'), true, false, false), Action::ToggleBookmark),
        (k(KeyPattern::Char('d'), true, true, false), Action::ToggleFavourite),
        (k(KeyPattern::Named(NamedKey::F2), false, false, false), Action::RenameItem),
        (k(KeyPattern::Char('q'), true, false, false), Action::Quit),
        (k(KeyPattern::Named(NamedKey::Escape), false, false, false), Action::Escape),
        (k(KeyPattern::Char('o'), true, false, false), Action::OpenFile),
        (k(KeyPattern::Named(NamedKey::F5), false, false, false), Action::Reload),
        (k(KeyPattern::Char('s'), true, false, false), Action::Save),
        (k(KeyPattern::Char('s'), true, true, false), Action::SaveAs),
        (k(KeyPattern::Char('e'), true, true, false), Action::ExtractPages),
        (k(KeyPattern::Char('p'), true, false, false), Action::Print),
        (k(KeyPattern::Char('w'), true, false, false), Action::CloseTab),
        (k(KeyPattern::Named(NamedKey::Tab), true, false, false), Action::NextTab),
        (k(KeyPattern::Named(NamedKey::Tab), true, true, false), Action::PrevTab),
        (k(KeyPattern::Char('g'), true, false, false), Action::FocusPageBox),
        (k(KeyPattern::Char('1'), true, false, false), Action::FitWidth),
        (k(KeyPattern::Char('2'), true, false, false), Action::FitPage),
        (k(KeyPattern::Char('r'), false, false, false), Action::RotateRight),
        (k(KeyPattern::Plus, true, true, false), Action::RotateRight),
        (k(KeyPattern::Char('l'), false, false, false), Action::RotateLeft),
        (k(KeyPattern::Minus, true, true, false), Action::RotateLeft),
        (k(KeyPattern::Char('w'), true, true, false), Action::ToggleWrapLines),
        (k(KeyPattern::Char('['), true, false, false), Action::TextSizeSmaller),
        (k(KeyPattern::Char(']'), true, false, false), Action::TextSizeLarger),
        (k(KeyPattern::Zero, true, true, false), Action::TextSizeReset),
        (k(KeyPattern::Plus, true, false, false), Action::ZoomIn),
        (k(KeyPattern::Minus, true, false, false), Action::ZoomOut),
        (k(KeyPattern::Zero, true, false, false), Action::ZoomReset),
        (k(KeyPattern::Char('v'), false, false, false), Action::ToggleContinuous),
        (k(KeyPattern::Char('b'), false, false, false), Action::ToggleBookView),
        (k(KeyPattern::Named(NamedKey::ArrowRight), false, false, false), Action::NextPage),
        (k(KeyPattern::Char('n'), false, false, false), Action::NextPage),
        (k(KeyPattern::Named(NamedKey::ArrowLeft), false, false, false), Action::PrevPage),
        (k(KeyPattern::Char('p'), false, false, false), Action::PrevPage),
        (k(KeyPattern::Named(NamedKey::Home), false, false, false), Action::FirstPage),
        (k(KeyPattern::Named(NamedKey::End), false, false, false), Action::LastPage),
        (k(KeyPattern::Named(NamedKey::ArrowUp), false, false, false), Action::ScrollUp),
        (k(KeyPattern::Named(NamedKey::ArrowDown), false, false, false), Action::ScrollDown),
        (k(KeyPattern::Named(NamedKey::PageDown), false, false, false), Action::PageDown),
        (k(KeyPattern::Named(NamedKey::Space), false, false, false), Action::PageDown),
        (k(KeyPattern::Named(NamedKey::PageUp), false, false, false), Action::PageUp),
        (k(KeyPattern::Named(NamedKey::Space), false, true, false), Action::PageUp),
        (k(KeyPattern::Mouse(MouseBtn::Back), false, false, false), Action::PrevPage),
        (k(KeyPattern::Mouse(MouseBtn::Forward), false, false, false), Action::NextPage),
        (k(KeyPattern::Char('f'), true, false, false), Action::Find),
        (k(KeyPattern::Char('b'), true, true, false), Action::SearchInBrowser),
        (k(KeyPattern::Named(NamedKey::F3), false, false, false), Action::FindNext),
        (k(KeyPattern::Named(NamedKey::Enter), false, false, false), Action::FindNext),
        (k(KeyPattern::Named(NamedKey::F3), false, true, false), Action::FindPrev),
        (k(KeyPattern::Named(NamedKey::Enter), false, true, false), Action::FindPrev),
        (k(KeyPattern::Char('c'), true, false, false), Action::Copy),
        (k(KeyPattern::Char('h'), true, false, false), Action::AnnotateHighlight),
        (k(KeyPattern::Char('u'), true, false, false), Action::AnnotateUnderline),
        (k(KeyPattern::Char('t'), true, false, false), Action::AnnotateStrikeOut),
        (k(KeyPattern::Char('u'), true, true, false), Action::AnnotateSquiggly),
        (k(KeyPattern::Char('n'), true, true, false), Action::AddNote),
        (k(KeyPattern::Named(NamedKey::Delete), false, false, false), Action::DeleteAnnotation),
        (k(KeyPattern::Char('m'), false, false, false), Action::ToggleMarker),
        (k(KeyPattern::Char('d'), false, false, false), Action::TogglePen),
        (k(KeyPattern::Char('z'), true, false, false), Action::Undo),
        (k(KeyPattern::Char('y'), true, false, false), Action::Redo),
        (k(KeyPattern::Char('z'), true, true, false), Action::Redo),
    ]
}

/// Look up an action in `table` for a mouse button press with modifiers.
pub fn lookup_mouse(
    table: &[(KeyDesc, Action)],
    btn: MouseBtn,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> Option<Action> {
    let target = KeyPattern::Mouse(btn);
    table
        .iter()
        .find(|(k, _)| k.ctrl == ctrl && k.shift == shift && k.alt == alt && k.key == target)
        .map(|(_, a)| *a)
}

/// Look up an action in `table` for the given event key and modifiers.
pub fn lookup(
    table: &[(KeyDesc, Action)],
    logical_key: &Key,
    physical_key: PhysicalKey,
    ctrl: bool,
    shift: bool,
    alt: bool,
) -> Option<Action> {
    let logical_text = match logical_key {
        Key::Character(s) => Some(s.as_str()),
        _ => None,
    };
    let resolved_altgr = if ctrl && alt {
        resolve_char_key(ctrl, shift, alt, logical_text, physical_key)
    } else {
        None
    };
    if let Some((_, act)) = table.iter().find(|(k, _)| {
        k.ctrl == ctrl
            && k.shift == shift
            && k.alt == alt
            && (key_matches(k.key, logical_key, physical_key)
                || (resolved_altgr.is_some() && resolved_altgr == Some(k.key)))
    }) {
        return Some(*act);
    }
    // Allow unshifted letter/navigation bindings to match even with Shift (e.g. upper-case R / L).
    if !ctrl && !alt && shift {
        return table
            .iter()
            .find(|(k, _)| !k.ctrl && !k.shift && !k.alt && key_matches(k.key, logical_key, physical_key))
            .map(|(_, act)| *act);
    }
    None
}

/// Return the primary display shortcut string for `action` from `table`.
pub fn shortcut_text(table: &[(KeyDesc, Action)], action: Action) -> Option<String> {
    table.iter().find(|(_, act)| *act == action).map(|(k, _)| k.display_text())
}

pub fn named_label(key: NamedKey) -> &'static str {
    match key {
        NamedKey::F1 => "F1",
        NamedKey::F2 => "F2",
        NamedKey::F3 => "F3",
        NamedKey::F4 => "F4",
        NamedKey::F5 => "F5",
        NamedKey::F6 => "F6",
        NamedKey::F7 => "F7",
        NamedKey::F8 => "F8",
        NamedKey::F9 => "F9",
        NamedKey::F10 => "F10",
        NamedKey::F11 => "F11",
        NamedKey::F12 => "F12",
        NamedKey::Enter => "Enter",
        NamedKey::Escape => "Esc",
        NamedKey::Tab => "Tab",
        NamedKey::Space => "Space",
        NamedKey::Backspace => "Backspace",
        NamedKey::Insert => "Ins",
        NamedKey::ArrowUp => "Up",
        NamedKey::ArrowDown => "Down",
        NamedKey::ArrowLeft => "Left",
        NamedKey::ArrowRight => "Right",
        NamedKey::PageUp => "PageUp",
        NamedKey::PageDown => "PageDown",
        NamedKey::Home => "Home",
        NamedKey::End => "End",
        NamedKey::Delete => "Del",
        _ => "",
    }
}

/// Map physical letter/digit keys to `KeyPattern` (used for AltGr recovery and fallbacks).
pub fn physical_alnum_pattern(phys: PhysicalKey) -> Option<KeyPattern> {
    let PhysicalKey::Code(code) = phys else { return None };
    let ch = match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        KeyCode::Digit1 => '1',
        KeyCode::Digit2 => '2',
        KeyCode::Digit3 => '3',
        KeyCode::Digit4 => '4',
        KeyCode::Digit5 => '5',
        KeyCode::Digit6 => '6',
        KeyCode::Digit7 => '7',
        KeyCode::Digit8 => '8',
        KeyCode::Digit9 => '9',
        KeyCode::Digit0 | KeyCode::Numpad0 => return Some(KeyPattern::Zero),
        _ => return None,
    };
    Some(KeyPattern::Char(ch))
}

/// Map non-alphanumeric fallback keys (plus/minus/zero) from physical key codes.
pub fn physical_fallback_pattern(phys: PhysicalKey) -> Option<KeyPattern> {
    if let Some(p) = physical_alnum_pattern(phys) {
        return Some(p);
    }
    match phys {
        PhysicalKey::Code(KeyCode::Equal | KeyCode::NumpadAdd) => Some(KeyPattern::Plus),
        PhysicalKey::Code(KeyCode::Minus | KeyCode::NumpadSubtract) => Some(KeyPattern::Minus),
        PhysicalKey::Code(KeyCode::BracketLeft) => Some(KeyPattern::Char('[')),
        PhysicalKey::Code(KeyCode::BracketRight) => Some(KeyPattern::Char(']')),
        _ => None,
    }
}

/// Resolve the `KeyPattern` to match/record from modifiers, logical character text, and physical key.
/// When `Ctrl+Alt` (Windows AltGr) alters or hides the logical character, prefers physical letters/digits.
pub fn resolve_char_key(
    ctrl: bool,
    _shift: bool,
    alt: bool,
    logical_text: Option<&str>,
    physical_key: PhysicalKey,
) -> Option<KeyPattern> {
    if ctrl && alt {
        if let Some(phys) = physical_alnum_pattern(physical_key) {
            return Some(phys);
        }
    }
    if let Some(c) = logical_text.and_then(single_non_control_char) {
        if let Some(sp) = special_char_pattern(c, physical_key) {
            return Some(sp);
        }
        if c.is_ascii_graphic() {
            return Some(KeyPattern::Char(c.to_ascii_lowercase()));
        }
    }
    physical_fallback_pattern(physical_key)
}

fn single_non_control_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let c = chars.next()?;
    (chars.next().is_none() && !c.is_control()).then_some(c)
}

fn special_char_pattern(c: char, phys: PhysicalKey) -> Option<KeyPattern> {
    if c == '+' || c == '=' || matches!(phys, PhysicalKey::Code(KeyCode::NumpadAdd | KeyCode::Equal)) {
        return Some(KeyPattern::Plus);
    }
    if c == '-'
        || (c == '_' && matches!(phys, PhysicalKey::Code(KeyCode::Minus)))
        || matches!(phys, PhysicalKey::Code(KeyCode::NumpadSubtract | KeyCode::Minus))
    {
        return Some(KeyPattern::Minus);
    }
    if c == '0' || matches!(phys, PhysicalKey::Code(KeyCode::Numpad0 | KeyCode::Digit0)) {
        return Some(KeyPattern::Zero);
    }
    None
}

fn key_matches(pattern: KeyPattern, logical_key: &Key, physical_key: PhysicalKey) -> bool {
    match pattern {
        KeyPattern::Named(target) => matches!(logical_key, Key::Named(k) if *k == target),
        KeyPattern::Char(target) => {
            matches!(logical_key, Key::Character(s) if {
                let mut it = s.chars();
                it.next().is_some_and(|c| c.eq_ignore_ascii_case(&target)) && it.next().is_none()
            }) || (target == '[' && matches!(physical_key, PhysicalKey::Code(KeyCode::BracketLeft)))
                || (target == ']' && matches!(physical_key, PhysicalKey::Code(KeyCode::BracketRight)))
        }
        KeyPattern::Plus => {
            matches!(logical_key, Key::Character(s) if s == "+" || s == "=")
                || matches!(physical_key, PhysicalKey::Code(KeyCode::NumpadAdd | KeyCode::Equal))
        }
        KeyPattern::Minus => {
            matches!(logical_key, Key::Character(s) if s == "-" || s == "_")
                || matches!(physical_key, PhysicalKey::Code(KeyCode::NumpadSubtract | KeyCode::Minus))
        }
        KeyPattern::Zero => {
            matches!(logical_key, Key::Character(s) if s == "0")
                || matches!(physical_key, PhysicalKey::Code(KeyCode::Numpad0 | KeyCode::Digit0))
        }
        KeyPattern::Mouse(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{Action, KeyDesc, default_table, lookup, shortcut_text};
    use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

    fn ch(s: &str) -> Key {
        Key::Character(s.into())
    }

    #[test]
    fn default_table_has_no_duplicate_keys() {
        let table = default_table();
        let mut seen: HashSet<KeyDesc> = HashSet::with_capacity(table.len());
        for (key, _) in &table {
            assert!(seen.insert(*key), "Duplicate key binding in default_table: {key:?}");
        }
    }

    #[test]
    fn rotate_keys_work_upper_lower_and_ctrl_shift() {
        let table = default_table();
        let r = PhysicalKey::Code(KeyCode::KeyR);
        let l = PhysicalKey::Code(KeyCode::KeyL);
        assert_eq!(lookup(&table, &ch("r"), r, false, false, false), Some(Action::RotateRight));
        assert_eq!(lookup(&table, &ch("R"), r, false, true, false), Some(Action::RotateRight));
        assert_eq!(lookup(&table, &ch("l"), l, false, false, false), Some(Action::RotateLeft));
        assert_eq!(lookup(&table, &ch("L"), l, false, true, false), Some(Action::RotateLeft));
        assert_eq!(lookup(&table, &ch("+"), PhysicalKey::Code(KeyCode::Equal), true, true, false), Some(Action::RotateRight));
        assert_eq!(lookup(&table, &ch("_"), PhysicalKey::Code(KeyCode::Minus), true, true, false), Some(Action::RotateLeft));
        assert_eq!(shortcut_text(&table, Action::RotateRight).as_deref(), Some("R"));
        assert_eq!(shortcut_text(&table, Action::RotateLeft).as_deref(), Some("L"));
    }

    #[test]
    fn alt_prevents_unwanted_shortcut_matches() {
        let table = default_table();
        let dummy = PhysicalKey::Code(KeyCode::KeyR);
        assert_eq!(lookup(&table, &ch("r"), dummy, false, false, true), None);
        assert_eq!(lookup(&table, &ch("q"), dummy, true, false, true), None);
    }

    #[test]
    fn maps_existing_app_and_nav_shortcuts() {
        let table = default_table();
        let dummy = PhysicalKey::Code(KeyCode::Space);
        assert_eq!(lookup(&table, &Key::Named(NamedKey::F8), dummy, false, false, false), Some(Action::ToggleToolbar));
        assert_eq!(lookup(&table, &ch("q"), dummy, true, false, false), Some(Action::Quit));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::Tab), dummy, true, false, false), Some(Action::NextTab));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::Tab), dummy, true, true, false), Some(Action::PrevTab));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::Space), dummy, false, false, false), Some(Action::PageDown));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::Space), dummy, false, true, false), Some(Action::PageUp));
        assert_eq!(lookup(&table, &ch("f"), dummy, true, false, false), Some(Action::Find));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::F3), dummy, false, false, false), Some(Action::FindNext));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::Enter), dummy, false, false, false), Some(Action::FindNext));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::F3), dummy, false, true, false), Some(Action::FindPrev));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::Enter), dummy, false, true, false), Some(Action::FindPrev));
        assert_eq!(shortcut_text(&table, Action::Find).as_deref(), Some("Ctrl+F"));
        assert_eq!(shortcut_text(&table, Action::FindNext).as_deref(), Some("F3"));
        assert_eq!(shortcut_text(&table, Action::FindPrev).as_deref(), Some("Shift+F3"));
        assert_eq!(lookup(&table, &ch("c"), dummy, true, false, false), Some(Action::Copy));
        assert_eq!(shortcut_text(&table, Action::Copy).as_deref(), Some("Ctrl+C"));
        assert_eq!(lookup(&table, &ch("h"), dummy, true, false, false), Some(Action::AnnotateHighlight));
        assert_eq!(lookup(&table, &ch("u"), dummy, true, false, false), Some(Action::AnnotateUnderline));
        assert_eq!(lookup(&table, &ch("t"), dummy, true, false, false), Some(Action::AnnotateStrikeOut));
        assert_eq!(lookup(&table, &ch("u"), dummy, true, true, false), Some(Action::AnnotateSquiggly));
        assert_eq!(lookup(&table, &ch("m"), dummy, false, false, false), Some(Action::ToggleMarker));
        assert_eq!(lookup(&table, &ch("M"), dummy, false, true, false), Some(Action::ToggleMarker));
        assert_eq!(lookup(&table, &ch("d"), dummy, false, false, false), Some(Action::TogglePen));
        assert_eq!(shortcut_text(&table, Action::AnnotateHighlight).as_deref(), Some("Ctrl+H"));
        assert_eq!(shortcut_text(&table, Action::AnnotateUnderline).as_deref(), Some("Ctrl+U"));
        assert_eq!(shortcut_text(&table, Action::AnnotateStrikeOut).as_deref(), Some("Ctrl+T"));
        assert_eq!(shortcut_text(&table, Action::AnnotateSquiggly).as_deref(), Some("Ctrl+Shift+U"));
        assert_eq!(shortcut_text(&table, Action::ToggleMarker).as_deref(), Some("M"));
        assert_eq!(shortcut_text(&table, Action::TogglePen).as_deref(), Some("D"));
        assert_eq!(lookup(&table, &ch("s"), dummy, true, false, false), Some(Action::Save));
        assert_eq!(lookup(&table, &ch("s"), dummy, true, true, false), Some(Action::SaveAs));
        assert_eq!(shortcut_text(&table, Action::Save).as_deref(), Some("Ctrl+S"));
        assert_eq!(shortcut_text(&table, Action::SaveAs).as_deref(), Some("Ctrl+Shift+S"));
        assert_eq!(lookup(&table, &ch("p"), dummy, true, false, false), Some(Action::Print));
        assert_eq!(shortcut_text(&table, Action::Print).as_deref(), Some("Ctrl+P"));
        assert_eq!(lookup(&table, &ch("b"), dummy, false, false, false), Some(Action::ToggleBookView));
        assert_eq!(lookup(&table, &ch("B"), dummy, false, true, false), Some(Action::ToggleBookView));
        assert_eq!(shortcut_text(&table, Action::ToggleBookView).as_deref(), Some("B"));
        assert_eq!(shortcut_text(&table, Action::ToggleEditSavedMarks), None);
        assert_eq!(lookup(&table, &Key::Named(NamedKey::F1), dummy, false, false, false), Some(Action::ShowShortcuts));
        assert_eq!(shortcut_text(&table, Action::ShowShortcuts).as_deref(), Some("F1"));
        assert_eq!(lookup(&table, &Key::Named(NamedKey::F5), dummy, false, false, false), Some(Action::Reload));
        assert_eq!(shortcut_text(&table, Action::Reload).as_deref(), Some("F5"));
        assert_eq!(lookup(&table, &ch("n"), dummy, true, true, false), Some(Action::AddNote));
        assert_eq!(shortcut_text(&table, Action::AddNote).as_deref(), Some("Ctrl+Shift+N"));
        assert_eq!(lookup(&table, &ch("e"), dummy, true, true, false), Some(Action::ExtractPages));
        assert_eq!(lookup(&table, &ch("w"), dummy, true, true, false), Some(Action::ToggleWrapLines));
        assert_eq!(lookup(&table, &ch("["), PhysicalKey::Code(KeyCode::BracketLeft), true, false, false), Some(Action::TextSizeSmaller));
        assert_eq!(lookup(&table, &ch("]"), PhysicalKey::Code(KeyCode::BracketRight), true, false, false), Some(Action::TextSizeLarger));
        assert_eq!(lookup(&table, &ch(")"), PhysicalKey::Code(KeyCode::Digit0), true, true, false), Some(Action::TextSizeReset));
        assert_eq!(shortcut_text(&table, Action::ExtractPages).as_deref(), Some("Ctrl+Shift+E"));
    }

    #[test]
    fn no_default_shortcut_uses_ctrl_alt() {
        for (k, act) in default_table() {
            assert!(!(k.ctrl && k.alt), "Default shortcut for {act:?} uses Ctrl+Alt: {k:?}");
        }
    }

    #[test]
    fn resolve_char_key_and_lookup_handle_altgr_characters() {
        use super::{KeyPattern, resolve_char_key};
        let key_e = PhysicalKey::Code(KeyCode::KeyE);
        let key_4 = PhysicalKey::Code(KeyCode::Digit4);
        let key_q = PhysicalKey::Code(KeyCode::KeyQ);
        let key_0 = PhysicalKey::Code(KeyCode::Digit0);

        // Ctrl+Alt (AltGr) turning KeyE into Euro, KeyQ into '@', Digit4 into Rupee, or control char.
        assert_eq!(resolve_char_key(true, false, true, Some("€"), key_e), Some(KeyPattern::Char('e')));
        assert_eq!(resolve_char_key(true, true, true, Some("€"), key_e), Some(KeyPattern::Char('e')));
        assert_eq!(resolve_char_key(true, false, true, Some("@"), key_q), Some(KeyPattern::Char('q')));
        assert_eq!(resolve_char_key(true, false, true, Some("₹"), key_4), Some(KeyPattern::Char('4')));
        assert_eq!(resolve_char_key(true, false, true, None, key_e), Some(KeyPattern::Char('e')));
        assert_eq!(resolve_char_key(true, false, true, Some("}"), key_0), Some(KeyPattern::Zero));

        // Without Ctrl+Alt, logical text continues to win (e.g. Shift+E, Ctrl+Shift+=, plain typing).
        assert_eq!(resolve_char_key(true, true, false, Some("E"), key_e), Some(KeyPattern::Char('e')));
        assert_eq!(resolve_char_key(true, true, false, Some("+"), PhysicalKey::Code(KeyCode::Equal)), Some(KeyPattern::Plus));

        // Custom Ctrl+Alt+E binding matches even when Windows sends '€' on English (India).
        let custom = vec![(KeyDesc::new(KeyPattern::Char('e'), true, false, true), Action::ExtractPages)];
        assert_eq!(lookup(&custom, &ch("€"), key_e, true, false, true), Some(Action::ExtractPages));
        assert_eq!(lookup(&custom, &Key::Unidentified(winit::keyboard::NativeKey::Unidentified), key_e, true, false, true), Some(Action::ExtractPages));
    }

    #[test]
    fn action_infos_covers_all_actions_with_unique_ids() {
        use super::{ACTION_INFOS, action_from_id, action_info};
        let mut ids = HashSet::new();
        for info in ACTION_INFOS {
            assert!(!info.id.is_empty() && !info.label.is_empty());
            assert!(ids.insert(info.id), "duplicate action id {}", info.id);
            assert_eq!(action_from_id(info.id), Some(info.action));
            assert_eq!(action_info(info.action).id, info.id);
        }
        assert_eq!(ACTION_INFOS.len(), 64);
        for (_, act) in default_table() {
            assert_eq!(action_info(act).action, act);
        }
        assert_eq!(action_info(Action::ToggleRememberPosition).id, "toggle_remember_position");
        assert_eq!(action_info(Action::ToggleRememberPosition).label, "Remember Last Reading Position");
        assert_eq!(action_info(Action::ToggleReopenSession).id, "toggle_reopen_session");
        assert_eq!(action_info(Action::ToggleReopenSession).label, "Reopen Previous Session's Files on Startup");
        assert_eq!(action_info(Action::ToggleBookmark).id, "toggle_bookmark");
        assert_eq!(action_info(Action::ToggleBookmark).label, "Edit Bookmark");
        assert_eq!(action_info(Action::ToggleFavourite).id, "toggle_favourite");
        assert_eq!(action_info(Action::ToggleFavourite).label, "Edit Favourite");
    }
}
