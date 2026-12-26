use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::bookmarks;
use crate::keys::{self, ACTION_INFOS, Action, KeyDesc, KeyPattern, MouseBtn, action_from_id, default_table};

/// Result of inspecting a key press while waiting to bind a shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureKey {
    ModifierOnly,
    Cancel,
    RemoveCurrent,
    Key(KeyDesc),
    Unsupported,
}

pub fn keys_file_path() -> Option<PathBuf> {
    Some(bookmarks::storage_dir()?.join("keys.txt"))
}

/// Format a shortcut cleanly for `keys.txt` (e.g. `Ctrl+Shift+S`, `Ctrl+MouseBack`).
pub fn format_combo(key: KeyDesc) -> String {
    key.file_text()
}

/// Format a shortcut for UI chips with spaced `+` separators (e.g. `Ctrl + Shift + S`).
pub fn format_chip(key: KeyDesc) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(4);
    if key.ctrl {
        parts.push("Ctrl".to_string());
    }
    if key.shift {
        parts.push("Shift".to_string());
    }
    if key.alt {
        parts.push("Alt".to_string());
    }
    parts.push(pattern_label(key.key));
    parts.join(" + ")
}

fn pattern_label(pat: KeyPattern) -> String {
    match pat {
        KeyPattern::Char(c) => c.to_ascii_uppercase().to_string(),
        KeyPattern::Plus => "+".to_string(),
        KeyPattern::Minus => "-".to_string(),
        KeyPattern::Zero => "0".to_string(),
        KeyPattern::Named(n) => keys::named_label(n).to_string(),
        KeyPattern::Mouse(m) => m.display_label().to_string(),
    }
}

/// Map a winit mouse button to a bindable `MouseBtn` (Left/Right are reserved and return `None`).
pub fn mouse_button_from_winit(btn: winit::event::MouseButton) -> Option<MouseBtn> {
    match btn {
        winit::event::MouseButton::Middle => Some(MouseBtn::Middle),
        winit::event::MouseButton::Back => Some(MouseBtn::Back),
        winit::event::MouseButton::Forward => Some(MouseBtn::Forward),
        _ => None,
    }
}

/// Parse shortcut text such as `Ctrl+Shift+S` or `Ctrl + +` back into `KeyDesc`.
pub fn parse_combo(raw: &str) -> Option<KeyDesc> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let (mut ctrl, mut shift, mut alt) = (false, false, false);
    loop {
        if let Some(rest) = strip_mod_prefix(s, &["ctrl", "control"]) {
            if ctrl {
                return None;
            }
            ctrl = true;
            s = rest;
        } else if let Some(rest) = strip_mod_prefix(s, &["shift"]) {
            if shift {
                return None;
            }
            shift = true;
            s = rest;
        } else if let Some(rest) = strip_mod_prefix(s, &["alt"]) {
            if alt {
                return None;
            }
            alt = true;
            s = rest;
        } else {
            break;
        }
    }
    let key = parse_key_pattern(s.trim())?;
    Some(KeyDesc::new(key, ctrl, shift, alt))
}

fn strip_mod_prefix<'a>(s: &'a str, names: &[&str]) -> Option<&'a str> {
    for name in names {
        if s.len() > name.len() && s[..name.len()].eq_ignore_ascii_case(name) {
            let after = s[name.len()..].trim_start();
            if let Some(rest) = after.strip_prefix('+') {
                let tail = rest.trim_start();
                if !tail.is_empty() {
                    return Some(tail);
                }
            }
        }
    }
    None
}

fn parse_key_pattern(tok: &str) -> Option<KeyPattern> {
    if tok.is_empty() {
        return None;
    }
    if let Some(m) = parse_mouse_token(tok) {
        return Some(KeyPattern::Mouse(m));
    }
    if let Some(named) = parse_named_key(tok) {
        return Some(KeyPattern::Named(named));
    }
    if tok == "+" || tok.eq_ignore_ascii_case("plus") || tok == "=" {
        return Some(KeyPattern::Plus);
    }
    if tok == "-" || tok.eq_ignore_ascii_case("minus") {
        return Some(KeyPattern::Minus);
    }
    if tok == "0" {
        return Some(KeyPattern::Zero);
    }
    let mut chars = tok.chars();
    let ch = chars.next()?;
    if chars.next().is_some() || !ch.is_ascii_graphic() {
        return None;
    }
    Some(KeyPattern::Char(ch.to_ascii_lowercase()))
}

fn parse_mouse_token(tok: &str) -> Option<MouseBtn> {
    match tok.to_ascii_lowercase().as_str() {
        "mousemiddle" | "mouse_middle" => Some(MouseBtn::Middle),
        "mouseback" | "mouse_back" => Some(MouseBtn::Back),
        "mouseforward" | "mouse_forward" => Some(MouseBtn::Forward),
        _ => None,
    }
}

fn parse_named_key(tok: &str) -> Option<NamedKey> {
    let lower = tok.to_ascii_lowercase();
    match lower.as_str() {
        "f1" => Some(NamedKey::F1),
        "f2" => Some(NamedKey::F2),
        "f3" => Some(NamedKey::F3),
        "f4" => Some(NamedKey::F4),
        "f5" => Some(NamedKey::F5),
        "f6" => Some(NamedKey::F6),
        "f7" => Some(NamedKey::F7),
        "f8" => Some(NamedKey::F8),
        "f9" => Some(NamedKey::F9),
        "f10" => Some(NamedKey::F10),
        "f11" => Some(NamedKey::F11),
        "f12" => Some(NamedKey::F12),
        "enter" | "return" => Some(NamedKey::Enter),
        "esc" | "escape" => Some(NamedKey::Escape),
        "tab" => Some(NamedKey::Tab),
        "space" => Some(NamedKey::Space),
        "backspace" | "bksp" => Some(NamedKey::Backspace),
        "ins" | "insert" => Some(NamedKey::Insert),
        "up" | "arrowup" => Some(NamedKey::ArrowUp),
        "down" | "arrowdown" => Some(NamedKey::ArrowDown),
        "left" | "arrowleft" => Some(NamedKey::ArrowLeft),
        "right" | "arrowright" => Some(NamedKey::ArrowRight),
        "pageup" | "pgup" => Some(NamedKey::PageUp),
        "pagedown" | "pgdn" => Some(NamedKey::PageDown),
        "home" => Some(NamedKey::Home),
        "end" => Some(NamedKey::End),
        "del" | "delete" => Some(NamedKey::Delete),
        _ => None,
    }
}

/// Convert a winit key event into a capture result without treating modifiers as bindings.
pub fn key_from_event(
    event: &KeyEvent,
    ctrl: bool,
    shift: bool,
    alt: bool,
    editing_existing: bool,
) -> CaptureKey {
    if is_modifier_key(&event.logical_key) {
        return CaptureKey::ModifierOnly;
    }
    if !ctrl && !shift && !alt {
        if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
            return CaptureKey::Cancel;
        }
        if matches!(event.logical_key, Key::Named(NamedKey::Backspace | NamedKey::Delete)) {
            return if editing_existing { CaptureKey::RemoveCurrent } else { CaptureKey::Cancel };
        }
    }
    match pattern_from_event(event, ctrl, shift, alt) {
        Some(pat) => CaptureKey::Key(KeyDesc::new(pat, ctrl, shift, alt)),
        None => CaptureKey::Unsupported,
    }
}

fn is_modifier_key(key: &Key) -> bool {
    matches!(
        key,
        Key::Named(
            NamedKey::Control
                | NamedKey::Shift
                | NamedKey::Alt
                | NamedKey::AltGraph
                | NamedKey::Super
                | NamedKey::Meta
                | NamedKey::CapsLock
                | NamedKey::NumLock
                | NamedKey::ScrollLock
        )
    )
}

fn pattern_from_event(event: &KeyEvent, ctrl: bool, shift: bool, alt: bool) -> Option<KeyPattern> {
    if let Key::Named(n) = event.logical_key {
        return (!keys::named_label(n).is_empty()).then_some(KeyPattern::Named(n));
    }
    let logical_text = match &event.logical_key {
        Key::Character(s) => Some(s.as_str()),
        _ => None,
    };
    keys::resolve_char_key(ctrl, shift, alt, logical_text, event.physical_key)
}

/// Return a short reason if `key` is reserved and cannot be assigned as a shortcut.
pub fn is_reserved(key: KeyDesc) -> Option<&'static str> {
    match key.key {
        KeyPattern::Named(NamedKey::Escape) if !key.ctrl && !key.shift && !key.alt => {
            Some("Esc is reserved.")
        }
        KeyPattern::Named(NamedKey::F4) if !key.ctrl && !key.shift && key.alt => {
            Some("Alt+F4 is reserved.")
        }
        KeyPattern::Named(NamedKey::Tab) if !key.ctrl && !key.shift && !key.alt => {
            Some("Tab is reserved.")
        }
        KeyPattern::Named(NamedKey::Enter) if !key.ctrl && !key.shift && !key.alt => {
            Some("Enter is reserved.")
        }
        _ => None,
    }
}

/// Return all shortcuts currently bound to `action` in table order.
pub fn shortcuts_for(table: &[(KeyDesc, Action)], action: Action) -> Vec<KeyDesc> {
    table.iter().filter(|(_, act)| *act == action).map(|(k, _)| *k).collect()
}

/// Return `true` when `action` currently differs from its default bindings.
pub fn action_differs(table: &[(KeyDesc, Action)], action: Action) -> bool {
    let defs = shortcuts_for(&default_table(), action);
    let cur = shortcuts_for(table, action);
    cur != defs
}

/// Return the conflicting action if `key` is already bound to an action other than `target`.
pub fn find_conflict(table: &[(KeyDesc, Action)], key: KeyDesc, target: Action) -> Option<Action> {
    table.iter().find(|(k, act)| *k == key && *act != target).map(|(_, act)| *act)
}

/// Set/replace/add a shortcut for `action`, optionally removing `key` from `steal_from`.
pub fn set_shortcut(
    table: &mut Vec<(KeyDesc, Action)>,
    action: Action,
    slot: Option<usize>,
    key: KeyDesc,
    steal_from: Option<Action>,
) {
    if let Some(other) = steal_from {
        table.retain(|(k, act)| !(*k == key && *act == other));
    }
    let mut list = shortcuts_for(table, action);
    match slot {
        Some(idx) if idx < list.len() => list[idx] = key,
        _ => list.push(key),
    }
    replace_action_list(table, action, &dedup_keys(&list));
}

/// Remove the shortcut at `slot` for `action`.
pub fn remove_shortcut(table: &mut Vec<(KeyDesc, Action)>, action: Action, slot: usize) {
    let mut list = shortcuts_for(table, action);
    if slot < list.len() {
        list.remove(slot);
        replace_action_list(table, action, &list);
    }
}

/// Return the first conflicting action if resetting `action` collides with another action.
pub fn first_reset_conflict(table: &[(KeyDesc, Action)], action: Action) -> Option<(KeyDesc, Action)> {
    for k in shortcuts_for(&default_table(), action) {
        if let Some(other) = find_conflict(table, k, action) {
            return Some((k, other));
        }
    }
    None
}

/// Restore `action` to its default bindings, stealing conflicting keys if `steal_conflicts` is set.
pub fn reset_action(table: &mut Vec<(KeyDesc, Action)>, action: Action, steal_conflicts: bool) {
    let defs = shortcuts_for(&default_table(), action);
    if steal_conflicts {
        for &k in &defs {
            table.retain(|(tk, act)| !(*tk == k && *act != action));
        }
    }
    replace_action_list(table, action, &defs);
}

fn replace_action_list(table: &mut Vec<(KeyDesc, Action)>, action: Action, new_keys: &[KeyDesc]) {
    let first_pos = table.iter().position(|(_, act)| *act == action).unwrap_or(table.len());
    let mut kept = Vec::with_capacity(table.len() + new_keys.len());
    let mut inserted = false;
    for (idx, item) in table.iter().copied().enumerate() {
        if idx == first_pos {
            insert_action_keys(&mut kept, action, new_keys);
            inserted = true;
        }
        if item.1 != action {
            kept.push(item);
        }
    }
    if !inserted {
        insert_action_keys(&mut kept, action, new_keys);
    }
    *table = kept;
}

fn insert_action_keys(out: &mut Vec<(KeyDesc, Action)>, action: Action, keys: &[KeyDesc]) {
    for &k in keys {
        out.push((k, action));
    }
}

fn dedup_keys(keys: &[KeyDesc]) -> Vec<KeyDesc> {
    let mut seen = HashSet::with_capacity(keys.len());
    let mut out = Vec::with_capacity(keys.len());
    for &k in keys {
        if seen.insert(k) {
            out.push(k);
        }
    }
    out
}

/// Serialize only actions whose shortcuts differ from `default_table()`.
pub fn serialize_diff(table: &[(KeyDesc, Action)]) -> String {
    let defaults = default_table();
    let mut out = String::new();
    for info in ACTION_INFOS {
        let def = shortcuts_for(&defaults, info.action);
        let cur = shortcuts_for(table, info.action);
        if cur == def {
            continue;
        }
        if cur.is_empty() {
            out.push_str(info.id);
            out.push_str("\tnone\n");
        } else {
            for k in cur {
                out.push_str(info.id);
                out.push('\t');
                out.push_str(&format_combo(k));
                out.push('\n');
            }
        }
    }
    out
}

/// Apply saved `keys.txt` overrides onto `defaults`, ignoring unknown or broken lines.
pub fn apply_diff(defaults: &[(KeyDesc, Action)], text: &str) -> Vec<(KeyDesc, Action)> {
    let overrides = parse_override_lines(text);
    let mut table = defaults.to_vec();
    for info in ACTION_INFOS {
        if let Some(list) = overrides.iter().find(|(act, _)| *act == info.action).map(|(_, ks)| ks) {
            replace_action_list(&mut table, info.action, &dedup_keys(list));
        }
    }
    table
}

fn parse_override_lines(text: &str) -> Vec<(Action, Vec<KeyDesc>)> {
    let mut overrides: Vec<(Action, Vec<KeyDesc>)> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((id_part, combo_part)) = line.split_once('\t') else { continue };
        let Some(action) = action_from_id(id_part.trim()) else { continue };
        let combo = combo_part.trim();
        let parsed = if combo.eq_ignore_ascii_case("none") {
            None
        } else if let Some(kd) = parse_combo(combo) {
            Some(kd)
        } else {
            continue;
        };
        let entry = match overrides.iter_mut().find(|(a, _)| *a == action) {
            Some((_, list)) => list,
            None => {
                overrides.push((action, Vec::new()));
                let idx = overrides.len() - 1;
                &mut overrides[idx].1
            }
        };
        match parsed {
            None => entry.clear(),
            Some(kd) => entry.push(kd),
        }
    }
    overrides
}

/// Load key bindings from `%APPDATA%\pdf_spike\keys.txt`, falling back cleanly to defaults.
pub fn load_key_bindings() -> Vec<(KeyDesc, Action)> {
    match keys_file_path() {
        Some(path) => load_key_bindings_from(&path),
        None => default_table(),
    }
}

pub fn load_key_bindings_from(path: &Path) -> Vec<(KeyDesc, Action)> {
    let defaults = default_table();
    let Ok(text) = fs::read_to_string(path) else {
        return defaults;
    };
    apply_diff(&defaults, &text)
}

/// Save key binding diffs atomically when content changed from what is on disk.
pub fn save_key_bindings(table: &[(KeyDesc, Action)]) -> Result<(), String> {
    let Some(path) = keys_file_path() else {
        return Err("APPDATA path is unavailable.".to_string());
    };
    save_key_bindings_to(&path, table)
}

pub fn save_key_bindings_to(path: &Path, table: &[(KeyDesc, Action)]) -> Result<(), String> {
    let content = serialize_diff(table);
    if !path.exists() && content.is_empty() {
        return Ok(());
    }
    if fs::read_to_string(path).ok().as_deref() == Some(content.as_str()) {
        return Ok(());
    }
    bookmarks::write_text_atomic(path, &content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::{KeyCode, NamedKey, PhysicalKey};

    fn unique_temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("pdf_spike_keymap_tests");
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("{}_{}_{}.txt", name, std::process::id(), line!()))
    }

    #[test]
    fn parse_and_format_roundtrip_all_keys_and_modifiers() {
        let named_keys = [
            NamedKey::F1, NamedKey::F2, NamedKey::F3, NamedKey::F4,
            NamedKey::F5, NamedKey::F6, NamedKey::F7, NamedKey::F8,
            NamedKey::F9, NamedKey::F10, NamedKey::F11, NamedKey::F12,
            NamedKey::Enter, NamedKey::Escape, NamedKey::Tab, NamedKey::Space,
            NamedKey::Backspace, NamedKey::Insert, NamedKey::Delete,
            NamedKey::Home, NamedKey::End, NamedKey::PageUp, NamedKey::PageDown,
            NamedKey::ArrowUp, NamedKey::ArrowDown, NamedKey::ArrowLeft, NamedKey::ArrowRight,
        ];
        let mut patterns: Vec<KeyPattern> = named_keys.into_iter().map(KeyPattern::Named).collect();
        patterns.extend([KeyPattern::Plus, KeyPattern::Minus, KeyPattern::Zero]);
        for c in 'a'..='z' {
            patterns.push(KeyPattern::Char(c));
        }
        for c in '1'..='9' {
            patterns.push(KeyPattern::Char(c));
        }
        patterns.extend([KeyPattern::Char(','), KeyPattern::Char('.'), KeyPattern::Char('/'), KeyPattern::Char('[')]);

        for pat in patterns {
            for (ctrl, shift, alt) in [(false, false, false), (true, false, false), (true, true, false), (false, false, true), (true, true, true)] {
                let kd = KeyDesc::new(pat, ctrl, shift, alt);
                let text = format_combo(kd);
                assert_eq!(parse_combo(&text), Some(kd), "roundtrip failed for {text:?}");
                let chip = format_chip(kd);
                assert_eq!(parse_combo(&chip), Some(kd), "chip roundtrip failed for {chip:?}");
            }
        }
        assert_eq!(parse_combo(""), None);
        assert_eq!(parse_combo("Ctrl+"), None);
        assert_eq!(parse_combo("Ctrl+Ctrl+S"), None);
        assert_eq!(parse_combo("Foo+S"), None);
    }

    #[test]
    fn checks_reserved_keys_and_conflicts() {
        let k = KeyDesc::new;
        assert!(is_reserved(k(KeyPattern::Named(NamedKey::Escape), false, false, false)).is_some());
        assert!(is_reserved(k(KeyPattern::Named(NamedKey::F4), false, false, true)).is_some());
        assert!(is_reserved(k(KeyPattern::Named(NamedKey::Tab), false, false, false)).is_some());
        assert!(is_reserved(k(KeyPattern::Named(NamedKey::Enter), false, false, false)).is_some());

        // Modified variants used in shortcuts are allowed.
        assert_eq!(is_reserved(k(KeyPattern::Named(NamedKey::Enter), false, true, false)), None);
        assert_eq!(is_reserved(k(KeyPattern::Named(NamedKey::Tab), true, false, false)), None);
        assert_eq!(is_reserved(k(KeyPattern::Named(NamedKey::F4), true, false, false)), None);

        let mut table = default_table();
        let ctrl_s = k(KeyPattern::Char('s'), true, false, false);
        assert_eq!(find_conflict(&table, ctrl_s, Action::OpenFile), Some(Action::Save));
        assert_eq!(find_conflict(&table, ctrl_s, Action::Save), None);

        set_shortcut(&mut table, Action::OpenFile, Some(0), ctrl_s, Some(Action::Save));
        assert_eq!(shortcuts_for(&table, Action::OpenFile), vec![ctrl_s]);
        assert!(shortcuts_for(&table, Action::Save).is_empty());
    }

    #[test]
    fn diff_storage_roundtrip_and_ignores_broken_lines() {
        let mut table = default_table();
        assert_eq!(serialize_diff(&table), "");

        let ctrl_k = KeyDesc::new(KeyPattern::Char('k'), true, false, false);
        set_shortcut(&mut table, Action::Save, Some(0), ctrl_k, None);
        remove_shortcut(&mut table, Action::Quit, 0);

        let serialized = serialize_diff(&table);
        assert!(serialized.contains("save\tCtrl+K\n"));
        assert!(serialized.contains("quit\tnone\n"));
        assert!(!serialized.contains("open_file\t"));

        let path = unique_temp_file("roundtrip");
        assert!(save_key_bindings_to(&path, &table).is_ok());

        let loaded = load_key_bindings_from(&path);
        assert_eq!(shortcuts_for(&loaded, Action::Save), vec![ctrl_k]);
        assert!(shortcuts_for(&loaded, Action::Quit).is_empty());
        assert_eq!(shortcuts_for(&loaded, Action::OpenFile), shortcuts_for(&default_table(), Action::OpenFile));

        // Append broken & unknown lines and ensure they are safely ignored.
        let noisy = format!("{serialized}unknown_action\tCtrl+L\nbroken_no_tab\nsave_as\tInvalidKeyName\n# comment\n");
        assert!(fs::write(&path, noisy.as_bytes()).is_ok());
        let loaded_noisy = load_key_bindings_from(&path);
        assert_eq!(shortcuts_for(&loaded_noisy, Action::Save), vec![ctrl_k]);
        assert!(shortcuts_for(&loaded_noisy, Action::Quit).is_empty());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn mouse_bindings_roundtrip_conflicts_reserved_and_file_io() {
        for btn in [MouseBtn::Middle, MouseBtn::Back, MouseBtn::Forward] {
            for (c, s, a) in [(false, false, false), (true, false, false), (true, true, true)] {
                let kd = KeyDesc::new(KeyPattern::Mouse(btn), c, s, a);
                let token = format_combo(kd);
                assert_eq!(parse_combo(&token), Some(kd));
                assert!(format_chip(kd).contains(btn.display_label()));
            }
        }
        assert!(mouse_button_from_winit(winit::event::MouseButton::Left).is_none());
        assert!(mouse_button_from_winit(winit::event::MouseButton::Right).is_none());
        assert_eq!(mouse_button_from_winit(winit::event::MouseButton::Middle), Some(MouseBtn::Middle));

        let mut table = default_table();
        let ctrl_mid = KeyDesc::new(KeyPattern::Mouse(MouseBtn::Middle), true, false, false);
        set_shortcut(&mut table, Action::FitWidth, None, ctrl_mid, None);
        assert_eq!(find_conflict(&table, ctrl_mid, Action::FitPage), Some(Action::FitWidth));

        let path = unique_temp_file("mouse_roundtrip");
        assert!(save_key_bindings_to(&path, &table).is_ok());
        let loaded = load_key_bindings_from(&path);
        assert!(shortcuts_for(&loaded, Action::FitWidth).contains(&ctrl_mid));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn altgr_capture_records_physical_letter_and_digit() {
        let mut table = default_table();
        let ev_e = keys::resolve_char_key(true, false, true, Some("€"), PhysicalKey::Code(KeyCode::KeyE)).unwrap();
        let bound = KeyDesc::new(ev_e, true, false, true);
        assert_eq!(format_combo(bound), "Ctrl+Alt+E");
        set_shortcut(&mut table, Action::ExtractPages, Some(0), bound, None);
        assert_eq!(
            keys::lookup(&table, &Key::Character("€".into()), PhysicalKey::Code(KeyCode::KeyE), true, false, true),
            Some(Action::ExtractPages)
        );
    }
}
