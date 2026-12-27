use std::fs;
use std::path::{Path, PathBuf};

use crate::annot::TabAnnotations;
use crate::document::Document;
use crate::find::TabFindState;
use crate::flow_layout::TextViewSettings;
use crate::selection::TextSelection;

pub type OpenDocFn = fn(&Path, Option<TextViewSettings>) -> Result<Box<dyn Document>, String>;

/// State for one open PDF tab. Only the active tab keeps `document` loaded.
pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    pub title: String,
    pub page: usize,
    pub zoom_percent: u32,
    pub scroll_x: i64,
    pub scroll_y: i64,
    pub continuous: bool,
    pub book_view: bool,
    pub cover_alone: bool,
    pub rotation: u16,
    pub page_sizes: Vec<(f32, f32)>,
    pub document: Option<Box<dyn Document>>,
    pub find: Option<TabFindState>,
    pub selection: Option<TextSelection>,
    pub annots: TabAnnotations,
    pub selected_annot: Option<u64>,
    pub bookmarks: Vec<crate::bookmarks::Bookmark>,
    pub has_outline: bool,
    pub has_file_favourite: bool,
    pub supports_text: bool,
    pub supports_annotations: bool,
    pub text_settings: Option<TextViewSettings>,
    pub sidebar_open: bool,
    pub is_epub: bool,
    pub restored_lastpos: bool,
    pub last_flow_pos: Option<(u16, u32)>,
    pub failed_reason: Option<String>,
    pub recovery_saved_seq: u64,
    pub recovery_checked: bool,
}

impl Tab {
    pub fn has_sidebar_items(&self) -> bool {
        self.has_outline || !self.bookmarks.is_empty() || self.has_file_favourite
    }

    /// True when a session tab was added lazily and has never been opened yet.
    pub fn never_loaded(&self) -> bool {
        self.document.is_none() && self.page_sizes.is_empty() && self.failed_reason.is_none()
    }
}

/// Manages open tabs and ensures only the active tab holds a loaded Document.
pub struct TabList {
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    open_fn: OpenDocFn,
}

impl TabList {
    pub fn new(open_fn: OpenDocFn) -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            open_fn,
        }
    }

    pub fn items(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn items_mut(&mut self) -> &mut [Tab] {
        &mut self.tabs
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    /// Open a file into a tab, or switch to it if it is already open.
    pub fn open_file(&mut self, path: &Path) -> Result<(), String> {
        self.open_file_with_settings(path, None)
    }

    /// Open a file with optional initial flowing text settings, or switch if already open.
    pub fn open_file_with_settings(
        &mut self,
        path: &Path,
        saved_settings: Option<TextViewSettings>,
    ) -> Result<(), String> {
        let key = normalize_path(path);
        if let Some(existing) = self.tabs.iter().position(|t| crate::bookmarks::paths_equal(&t.path, &key)) {
            return self.switch_to(existing);
        }
        let doc = crate::crash::guard_call(|| (self.open_fn)(path, saved_settings))
            .map_err(|p| format!("Unexpected error opening document: {p}"))??;
        self.open_loaded_doc(path, doc)
    }

    /// Append an unloaded tab for startup session restore without parsing the file yet.
    pub fn add_lazy_tab(&mut self, path: &Path, saved_settings: Option<TextViewSettings>) -> bool {
        let key = normalize_path(path);
        if self.tabs.iter().any(|t| crate::bookmarks::paths_equal(&t.path, &key)) {
            return false;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab {
            id,
            path: key,
            title: file_title(path),
            page: 0,
            zoom_percent: 100,
            scroll_x: 0,
            scroll_y: 0,
            continuous: true,
            book_view: false,
            cover_alone: true,
            rotation: 0,
            page_sizes: Vec::new(),
            document: None,
            find: None,
            selection: None,
            annots: TabAnnotations::default(),
            selected_annot: None,
            bookmarks: Vec::new(),
            has_outline: false,
            has_file_favourite: false,
            supports_text: true,
            supports_annotations: false,
            text_settings: saved_settings,
            sidebar_open: false,
            is_epub: false,
            restored_lastpos: false,
            last_flow_pos: None,
            failed_reason: None,
            recovery_saved_seq: 0,
            recovery_checked: false,
        });
        true
    }

    /// Insert or switch to an already-loaded Document (used by both sync and async opens).
    pub fn open_loaded_doc(&mut self, path: &Path, doc: Box<dyn Document>) -> Result<(), String> {
        let key = normalize_path(path);
        if let Some(existing) = self.tabs.iter().position(|t| crate::bookmarks::paths_equal(&t.path, &key)) {
            return self.switch_to(existing);
        }
        let count = crate::safe_alloc::check_page_count(doc.page_count())?;
        let mut page_sizes = crate::safe_alloc::try_vec_with_capacity(count, "page sizes")?;
        for i in 0..count {
            page_sizes.push(doc.page_size(i, 0));
        }
        let title = file_title(path);
        let has_outline = doc.has_outline();
        let supports_text = doc.supports_text();
        let supports_annotations = doc.supports_annotations();
        let text_settings = doc.text_settings();
        let is_epub = doc.is_epub();
        let mut bookmarks = crate::bookmarks::load_bookmarks_for_doc(&key);
        crate::bookmarks::remap_bookmarks_for_doc(&mut bookmarks, doc.as_ref());
        let has_file_favourite = crate::bookmarks::has_favourite_for_doc(&key);

        self.unload_active();
        let id = self.next_id;
        self.next_id += 1;
        let sidebar_open = has_outline || has_file_favourite || !bookmarks.is_empty();
        self.tabs.push(Tab {
            id,
            path: key,
            title,
            page: 0,
            zoom_percent: 100,
            scroll_x: 0,
            scroll_y: 0,
            continuous: true,
            book_view: false,
            cover_alone: true,
            rotation: 0,
            page_sizes,
            document: Some(doc),
            find: None,
            selection: None,
            annots: TabAnnotations::default(),
            selected_annot: None,
            bookmarks,
            has_outline,
            has_file_favourite,
            supports_text,
            supports_annotations,
            text_settings,
            sidebar_open,
            is_epub,
            restored_lastpos: false,
            last_flow_pos: None,
            failed_reason: None,
            recovery_saved_seq: 0,
            recovery_checked: false,
        });
        self.active = self.tabs.len() - 1;
        Ok(())
    }

    /// Drop the active document first, then load the target tab's document.
    pub fn switch_to(&mut self, index: usize) -> Result<(), String> {
        if index >= self.tabs.len() {
            return Ok(());
        }
        if index == self.active && self.tabs[index].document.is_some() {
            return Ok(());
        }

        self.unload_active();
        if self.tabs[index].failed_reason.is_some() {
            self.active = index;
            return Ok(());
        }
        if self.tabs[index].document.is_some() {
            self.active = index;
            return Ok(());
        }
        let saved_settings = self.tabs[index].text_settings;
        let doc = crate::crash::guard_call(|| (self.open_fn)(&self.tabs[index].path, saved_settings))
            .map_err(|p| format!("Unexpected error opening document: {p}"))??;
        apply_loaded_to_tab(&mut self.tabs[index], doc)?;
        self.active = index;
        Ok(())
    }

    /// Close a tab and load the next active tab's document if needed.
    pub fn close_tab(&mut self, index: usize) -> Result<(), String> {
        if index >= self.tabs.len() {
            return Ok(());
        }
        let mut removed = self.tabs.remove(index);
        if let Some(mut find) = removed.find.take() {
            find.cancel_search();
        }
        if self.tabs.is_empty() {
            self.active = 0;
            return Ok(());
        }

        if index < self.active {
            self.active -= 1;
            return Ok(());
        }
        if index == self.active {
            self.active = index.min(self.tabs.len() - 1);
            if self.tabs[self.active].failed_reason.is_none() {
                let saved_settings = self.tabs[self.active].text_settings;
                let doc = crate::crash::guard_call(|| (self.open_fn)(&self.tabs[self.active].path, saved_settings))
                    .map_err(|p| format!("Unexpected error opening document: {p}"))??;
                apply_loaded_to_tab(&mut self.tabs[self.active], doc)?;
            }
        }
        Ok(())
    }

    pub fn next_tab(&mut self) -> Result<(), String> {
        if self.tabs.len() <= 1 {
            return Ok(());
        }
        self.switch_to((self.active + 1) % self.tabs.len())
    }

    pub fn prev_tab(&mut self) -> Result<(), String> {
        if self.tabs.len() <= 1 {
            return Ok(());
        }
        let prev = (self.active + self.tabs.len() - 1) % self.tabs.len();
        self.switch_to(prev)
    }

    fn unload_active(&mut self) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.text_settings.is_some() {
                if let Some(doc) = tab.document.as_deref() {
                    if let Some(pos) = doc.page_pos_at(tab.page, 0.0) {
                        tab.last_flow_pos = Some(pos);
                    }
                }
            }
            if let Some(mut find) = tab.find.take() {
                find.cancel_search();
            }
            tab.selection = None;
            tab.selected_annot = None;
            if !tab.is_epub && tab.text_settings.is_none() {
                tab.document = None;
                tab.bookmarks.clear();
            }
            tab.bookmarks.shrink_to_fit();
            tab.has_file_favourite = false;
        }
    }
}

pub fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn apply_loaded_to_tab(tab: &mut Tab, doc: Box<dyn Document>) -> Result<(), String> {
    let count = crate::safe_alloc::check_page_count(doc.page_count())?;
    let mut page_sizes = crate::safe_alloc::try_vec_with_capacity(count, "page sizes")?;
    for i in 0..count {
        page_sizes.push(doc.page_size(i, 0));
    }
    let has_outline = doc.has_outline();
    let supports_text = doc.supports_text();
    let supports_annotations = doc.supports_annotations();
    let text_settings = doc.text_settings();
    tab.page = tab.page.min(count - 1);
    tab.page_sizes = page_sizes;
    tab.document = Some(doc);
    tab.has_outline = has_outline;
    tab.supports_text = supports_text;
    tab.supports_annotations = supports_annotations;
    tab.text_settings = text_settings;
    tab.is_epub = tab.document.as_deref().is_some_and(|d| d.is_epub());
    tab.bookmarks = crate::bookmarks::load_bookmarks_for_doc(&tab.path);
    if let Some(d) = tab.document.as_deref() {
        crate::bookmarks::remap_bookmarks_for_doc(&mut tab.bookmarks, d);
    }
    tab.has_file_favourite = crate::bookmarks::has_favourite_for_doc(&tab.path);
    Ok(())
}

pub fn file_title(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
    }

    struct StubDoc(usize);
    impl Document for StubDoc {
        fn page_count(&self) -> usize { self.0 }
        fn page_size(&self, _: usize, _: u16) -> (f32, f32) { (612.0, 792.0) }
        fn page_text(&self, _: usize) -> Result<crate::document::PageText, String> { unreachable!() }
        fn render_page(&self, _: usize, _: f32, _: u16) -> Result<crate::document::Bitmap, String> { unreachable!() }
        fn render_region(&self, _: usize, _: f32, _: u16, _: u32, _: u32, _: u32, _: u32, _: &[(u32, i32)]) -> Result<crate::document::Bitmap, String> { unreachable!() }
    }

    fn stub_open(_: &Path, _: Option<TextViewSettings>) -> Result<Box<dyn Document>, String> {
        Ok(Box::new(StubDoc(5)))
    }

    #[test]
    fn bookmarks_belong_only_to_active_tab_across_tab_changes() {
        let _g = test_lock();
        let dir = std::env::temp_dir().join(format!("pdf_spike_tab_bm_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file_a = dir.join("alpha.pdf");
        let file_b = dir.join("beta.pdf");
        let file_c = dir.join("gamma.pdf");
        fs::write(&file_a, b"%PDF").unwrap();
        fs::write(&file_b, b"%PDF").unwrap();
        fs::write(&file_c, b"%PDF").unwrap();

        let prev_appdata = std::env::var_os("APPDATA");
        unsafe { std::env::set_var("APPDATA", &dir); }

        crate::bookmarks::save_bookmarks_for_doc(
            &file_a,
            &[crate::bookmarks::Bookmark { page: 0, offset_pt: 0.0, heading: "AlphaOne".into(), chapter: None, char_offset: None }],
        ).unwrap();
        crate::bookmarks::save_bookmarks_for_doc(
            &file_b,
            &[crate::bookmarks::Bookmark { page: 2, offset_pt: 0.0, heading: "BetaThree".into(), chapter: None, char_offset: None }],
        ).unwrap();

        let mut list = TabList::new(stub_open);
        list.open_file(&file_a).unwrap();
        assert_eq!(list.active_tab().unwrap().bookmarks.len(), 1);
        assert_eq!(list.active_tab().unwrap().bookmarks[0].heading, "AlphaOne");

        // Open file B -> active shows only B, file A data is freed.
        list.open_file(&file_b).unwrap();
        assert_eq!(list.active_tab().unwrap().bookmarks.len(), 1);
        assert_eq!(list.active_tab().unwrap().bookmarks[0].heading, "BetaThree");
        assert!(list.items()[0].bookmarks.is_empty());
        assert!(list.items()[0].document.is_none());

        // Open file C with no bookmarks -> active shows empty bookmarks, file B data freed.
        list.open_file(&file_c).unwrap();
        assert!(list.active_tab().unwrap().bookmarks.is_empty());
        assert!(list.items()[1].bookmarks.is_empty());

        // Switch back to tab 0 (A) -> reloads only A's bookmarks.
        list.switch_to(0).unwrap();
        assert_eq!(list.active_tab().unwrap().bookmarks[0].heading, "AlphaOne");

        // Close active tab 0 -> active shifts to tab B with only B's bookmarks.
        list.close_tab(0).unwrap();
        assert_eq!(list.active_tab().unwrap().bookmarks.len(), 1);
        assert_eq!(list.active_tab().unwrap().bookmarks[0].heading, "BetaThree");

        match prev_appdata {
            Some(v) => unsafe { std::env::set_var("APPDATA", v); },
            None => unsafe { std::env::remove_var("APPDATA"); },
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
