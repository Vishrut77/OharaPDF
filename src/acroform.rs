//! Minimal PDF AcroForm model supporting text fields, checkboxes, and radio buttons.

use std::collections::BTreeSet;

use crate::annot_pdf::encode_pdf_text_string;
use crate::document::TextBox;
use crate::textinput::TextInput;

pub const FF_READ_ONLY: u32 = 1 << 0;
pub const FF_MULTILINE: u32 = 1 << 12;
pub const FF_RADIO: u32 = 1 << 15;
pub const FF_PUSHBUTTON: u32 = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormFieldKind {
    Text { multiline: bool },
    Checkbox,
    Radio,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    pub id: u64,
    pub widget_ref: (u32, u16),
    pub parent_ref: Option<(u32, u16)>,
    pub page: usize,
    pub rect: TextBox,
    pub kind: FormFieldKind,
    pub name: String,
    pub on_state: String,
    pub value: String,
    pub checked: bool,
    pub read_only: bool,
    pub font_size: f32,
    pub modified: bool,
}

impl FormField {
    /// Encode this field's `/V` PDF value bytes.
    pub fn pdf_v_value(&self) -> Vec<u8> {
        match self.kind {
            FormFieldKind::Text { .. } => encode_pdf_text_string(&self.value),
            FormFieldKind::Checkbox | FormFieldKind::Radio => {
                if self.checked {
                    pdf_name_bytes(&self.on_state)
                } else {
                    b"/Off".to_vec()
                }
            }
        }
    }

    /// Encode this widget's `/AS` appearance state PDF name bytes.
    pub fn pdf_as_value(&self) -> Vec<u8> {
        if self.checked {
            pdf_name_bytes(&self.on_state)
        } else {
            b"/Off".to_vec()
        }
    }
}

pub fn pdf_name_bytes(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(name.len() + 4);
    out.push(b'/');
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.') {
            out.push(b);
        } else {
            out.extend_from_slice(format!("#{b:02X}").as_bytes());
        }
    }
    out
}

pub fn classify_field(ft: &[u8], ff: u32) -> Option<FormFieldKind> {
    match ft {
        b"Tx" => Some(FormFieldKind::Text { multiline: (ff & FF_MULTILINE) != 0 }),
        b"Btn" => {
            if (ff & FF_PUSHBUTTON) != 0 {
                None
            } else if (ff & FF_RADIO) != 0 {
                Some(FormFieldKind::Radio)
            } else {
                Some(FormFieldKind::Checkbox)
            }
        }
        _ => None,
    }
}

#[derive(Default)]
pub struct FormStore {
    pub fields: Vec<FormField>,
    loaded_pages: BTreeSet<usize>,
    pub active_field: Option<u64>,
    pub input: TextInput,
    next_id: u64,
}

impl FormStore {
    pub fn needs_page_load(&self, page: usize) -> bool {
        !self.loaded_pages.contains(&page)
    }

    pub fn insert_loaded_for_page(&mut self, page: usize, mut items: Vec<FormField>) {
        if !self.loaded_pages.insert(page) {
            return;
        }
        for mut f in items.drain(..) {
            if self.fields.iter().any(|e| e.widget_ref == f.widget_ref) {
                continue;
            }
            self.next_id += 1;
            f.id = self.next_id;
            self.fields.push(f);
        }
    }

    pub fn get(&self, id: u64) -> Option<&FormField> {
        self.fields.iter().find(|f| f.id == id)
    }

    pub fn hit_test(&self, page: usize, px: f32, py: f32) -> Option<u64> {
        for f in self.fields.iter().rev() {
            if f.page != page {
                continue;
            }
            let r = f.rect;
            if px >= r.x && px <= r.x + r.width && py >= r.y && py <= r.y + r.height {
                return Some(f.id);
            }
        }
        None
    }

    /// Click a checkbox or radio button; returns `true` if state changed.
    pub fn toggle_button(&mut self, id: u64) -> bool {
        let Some((kind, parent_ref, name, checked, read_only)) = self
            .fields
            .iter()
            .find(|f| f.id == id)
            .map(|f| (f.kind, f.parent_ref, f.name.clone(), f.checked, f.read_only))
        else {
            return false;
        };
        if read_only {
            return false;
        }
        match kind {
            FormFieldKind::Checkbox => {
                if let Some(f) = self.fields.iter_mut().find(|f| f.id == id) {
                    f.checked = !checked;
                    f.modified = true;
                    return true;
                }
                false
            }
            FormFieldKind::Radio => {
                let mut changed = false;
                for f in &mut self.fields {
                    if f.kind != FormFieldKind::Radio {
                        continue;
                    }
                    let same_group = (parent_ref.is_some() && f.parent_ref == parent_ref)
                        || (parent_ref.is_none() && !name.is_empty() && f.name == name);
                    if !same_group {
                        continue;
                    }
                    let want = f.id == id;
                    if f.checked != want {
                        f.checked = want;
                        f.modified = true;
                        changed = true;
                    }
                }
                changed
            }
            FormFieldKind::Text { .. } => false,
        }
    }

    pub fn focus_text(&mut self, id: u64) -> bool {
        let Some(f) = self.fields.iter().find(|f| f.id == id) else {
            return false;
        };
        if f.read_only || !matches!(f.kind, FormFieldKind::Text { .. }) {
            return false;
        }
        self.active_field = Some(id);
        self.input.text = f.value.clone();
        self.input.focus_select_all();
        true
    }

    pub fn sync_active_text(&mut self) -> bool {
        let Some(id) = self.active_field else {
            return false;
        };
        let Some(f) = self.fields.iter_mut().find(|f| f.id == id) else {
            self.active_field = None;
            return false;
        };
        if f.value != self.input.text {
            f.value = self.input.text.clone();
            f.modified = true;
            return true;
        }
        false
    }

    pub fn blur_text(&mut self) -> bool {
        let changed = self.sync_active_text();
        let was_active = self.active_field.take().is_some();
        self.input.blur();
        changed || was_active
    }

    pub fn skip_refs_for_page(&self, page: usize) -> Vec<(u32, i32)> {
        self.fields
            .iter()
            .filter(|f| f.page == page && f.modified)
            .map(|f| (f.widget_ref.0, f.widget_ref.1 as i32))
            .collect()
    }

    pub fn is_dirty(&self) -> bool {
        self.fields.iter().any(|f| f.modified)
    }

    pub fn clear_all(&mut self) {
        self.fields.clear();
        self.loaded_pages.clear();
        self.active_field = None;
        self.input.blur();
        self.input.text.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_field(widget_num: u32, kind: FormFieldKind, name: &str, parent: Option<(u32, u16)>) -> FormField {
        FormField {
            id: 0,
            widget_ref: (widget_num, 0),
            parent_ref: parent,
            page: 0,
            rect: TextBox { x: 10.0, y: 10.0 + widget_num as f32 * 20.0, width: 80.0, height: 16.0 },
            kind,
            name: name.to_string(),
            on_state: "Yes".to_string(),
            value: String::new(),
            checked: false,
            read_only: false,
            font_size: 11.0,
            modified: false,
        }
    }

    #[test]
    fn classifies_fields_and_encodes_values() {
        assert_eq!(classify_field(b"Tx", 0), Some(FormFieldKind::Text { multiline: false }));
        assert_eq!(classify_field(b"Tx", FF_MULTILINE), Some(FormFieldKind::Text { multiline: true }));
        assert_eq!(classify_field(b"Btn", 0), Some(FormFieldKind::Checkbox));
        assert_eq!(classify_field(b"Btn", FF_RADIO), Some(FormFieldKind::Radio));
        assert_eq!(classify_field(b"Btn", FF_PUSHBUTTON), None);
        assert_eq!(pdf_name_bytes("Option 1"), b"/Option#201");
    }

    #[test]
    fn checkbox_and_radio_group_toggle_and_text_edit_work() {
        let mut store = FormStore::default();
        store.insert_loaded_for_page(0, vec![
            mk_field(1, FormFieldKind::Checkbox, "agree", None),
            mk_field(2, FormFieldKind::Radio, "grp", Some((99, 0))),
            mk_field(3, FormFieldKind::Radio, "grp", Some((99, 0))),
            mk_field(4, FormFieldKind::Text { multiline: false }, "full_name", None),
        ]);
        let cb_id = store.fields[0].id;
        let r1 = store.fields[1].id;
        let r2 = store.fields[2].id;
        let tx = store.fields[3].id;

        assert!(store.toggle_button(cb_id));
        assert!(store.get(cb_id).unwrap().checked);
        assert_eq!(store.get(cb_id).unwrap().pdf_v_value(), b"/Yes");

        assert!(store.toggle_button(r1));
        assert!(store.get(r1).unwrap().checked && !store.get(r2).unwrap().checked);
        assert!(store.toggle_button(r2));
        assert!(!store.get(r1).unwrap().checked && store.get(r2).unwrap().checked);

        assert!(store.focus_text(tx));
        store.input.text = "Ada".to_string();
        assert!(store.blur_text());
        assert_eq!(store.get(tx).unwrap().value, "Ada");
        assert!(store.is_dirty());
        assert_eq!(store.skip_refs_for_page(0).len(), 4);
    }
}
