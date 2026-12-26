//! Self-drawn Settings modal panel (reading & startup toggles + numeric wheel/touchpad sensitivity + search engine).

use winit::event::{KeyEvent, MouseButton, MouseScrollDelta};
use winit::keyboard::{Key, NamedKey};

use crate::icons;
use crate::lastpos::{MAX_SENSITIVITY, MIN_SENSITIVITY, Prefs, ReadingMode};

const THEME_MODES: [(ReadingMode, &str); 3] = [
    (ReadingMode::Normal, "Normal"),
    (ReadingMode::Dark, "Dark"),
    (ReadingMode::Sepia, "Sepia"),
];
use crate::search_web::{self, SearchEngine};
use crate::text::TextRenderer;
use crate::textinput::TextInput;
use crate::toolbar::RectPx;
use crate::toolpanel::{self, ACCENT_COLOR};

const PANEL_BG: u32 = 0x0024_2424;
const PANEL_BORDER: u32 = 0x0048_4848;
const SURFACE_ALT: u32 = 0x002F_2F2F;
const HOVER_BG: u32 = 0x0036_475E;
const TRACK_BG: u32 = 0x0017_1717;
const KNOB_COLOR: u32 = 0x00F4_F4F4;
const TEXT_MAIN: u32 = 0x00EC_ECEC;
const TEXT_MUTED: u32 = 0x009C_9C9C;
const TEXT_ERR: u32 = 0x00F2_8B82;
const SEP_COLOR: u32 = 0x0038_3838;
const SCROLL_TRACK: u32 = 0x001D_1D1D;
const SCROLL_THUMB: u32 = 0x0058_5858;

const SENSITIVITY_STEP: f32 = 0.05;
const ERR_SENSITIVITY_RANGE: &str = "Enter 0.25x – 4.00x";
const GITHUB_RELEASES_URL: &str = "https://github.com/Vishrut77/OharaPDF/releases/latest";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelSource {
    MouseWheel,
    Touchpad,
}

/// Whole integer `LineDelta` steps are mouse wheel notches; `PixelDelta` or fractional `LineDelta`
/// indicates a precision touchpad or high-resolution wheel.
pub fn classify_wheel_source(delta: MouseScrollDelta) -> WheelSource {
    match delta {
        MouseScrollDelta::PixelDelta(_) => WheelSource::Touchpad,
        MouseScrollDelta::LineDelta(lx, ly) => {
            let is_whole = |v: f32| v == 0.0 || (v.abs() >= 1.0 && (v - v.round()).abs() < 0.01);
            if is_whole(lx) && is_whole(ly) {
                WheelSource::MouseWheel
            } else {
                WheelSource::Touchpad
            }
        }
    }
}

pub fn zoom_step_factor(speed: f32) -> f32 {
    1.0 + 0.10 * speed.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY)
}

/// Parse and validate a sensitivity multiplier string (e.g. `"1.00x"`, `"1.25"`, `"0.5 X"`).
pub fn parse_sensitivity_input(raw: &str) -> Result<f32, &'static str> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_suffix(['x', 'X']).unwrap_or(trimmed).trim();
    if stripped.is_empty() {
        return Err(ERR_SENSITIVITY_RANGE);
    }
    let val: f32 = stripped.parse().map_err(|_| ERR_SENSITIVITY_RANGE)?;
    if !val.is_finite() || val < MIN_SENSITIVITY || val > MAX_SENSITIVITY {
        return Err(ERR_SENSITIVITY_RANGE);
    }
    Ok(val)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsEvent {
    Handled,
    Redraw,
    Changed,
    Closed,
    Outside,
}

/// Hover and cursor feedback returned by `SettingsPanel::on_mouse_move`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsHoverResult {
    pub redraw: bool,
    pub over_text_input: bool,
}

/// Mutually exclusive keyboard focus target inside the Settings panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusedControl {
    None,
    Toggle(usize),
    ThemeRadio(usize),
    SpeedInput(usize),
    ResetBtn(usize),
    SearchRadio(usize),
    CustomUrl,
}

#[derive(Clone, Copy)]
struct ToggleRow {
    row: RectPx,
    pill: RectPx,
}

#[derive(Clone, Copy)]
struct SpeedRowGeom {
    row: RectPx,
    label: RectPx,
    input: RectPx,
    reset: RectPx,
    error: Option<RectPx>,
}

struct PanelGeom {
    panel: RectPx,
    header: RectPx,
    close_btn: RectPx,
    content_area: RectPx,
    total_content_h: u32,
    reading_hdr_y: u32,
    toggles: [ToggleRow; 2],
    theme_sep_y: u32,
    theme_hdr_y: u32,
    theme_radios: [RectPx; 3],
    sens_sep_y: u32,
    sens_hdr_y: u32,
    speeds: [SpeedRowGeom; 4],
    search_sep_y: u32,
    search_hdr_y: u32,
    radios: [RectPx; 5],
    custom_box: Option<RectPx>,
    custom_err_y: Option<u32>,
    update_sep_y: u32,
    update_btn: RectPx,
}

pub struct SettingsPanel {
    pub speed_inputs: [TextInput; 4],
    pub speed_errors: [Option<&'static str>; 4],
    pub custom_input: TextInput,
    pub custom_error: Option<&'static str>,
    pub focused: FocusedControl,
    scroll_px: f32,
    scroll_buf: Vec<u32>,
    last_viewport: Option<(u32, u32, f64)>,
    hover_toggle: Option<usize>,
    hover_theme: Option<usize>,
    hover_speed_input: Option<usize>,
    hover_reset: Option<usize>,
    hover_radio: Option<usize>,
    hover_custom_input: bool,
    hover_update: bool,
    hover_close: bool,
}

impl SettingsPanel {
    pub fn new(prefs: &Prefs) -> Self {
        let vals = [
            prefs.zoom_wheel_speed,
            prefs.zoom_pinch_speed,
            prefs.scroll_wheel_speed,
            prefs.scroll_touchpad_speed,
        ];
        let mut speed_inputs: [TextInput; 4] = Default::default();
        for (inp, &val) in speed_inputs.iter_mut().zip(&vals) {
            inp.set_text(&format!("{:.2}x", val.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY)));
        }

        let mut custom_input = TextInput::default();
        custom_input.set_text(&prefs.custom_search_url);
        let custom_error = if prefs.search_engine == SearchEngine::Custom {
            search_web::validate_custom_template(&prefs.custom_search_url).err()
        } else {
            None
        };
        Self {
            speed_inputs,
            speed_errors: [None; 4],
            custom_input,
            custom_error,
            focused: FocusedControl::None,
            scroll_px: 0.0,
            scroll_buf: Vec::new(),
            last_viewport: None,
            hover_toggle: None,
            hover_theme: None,
            hover_speed_input: None,
            hover_reset: None,
            hover_radio: None,
            hover_custom_input: false,
            hover_update: false,
            hover_close: false,
        }
    }

    /// Handle a key press while Settings is open.
    pub fn on_key(&mut self, event: &KeyEvent, ctrl: bool, shift: bool, prefs: &mut Prefs) -> SettingsEvent {
        if let Some(ev) = self.handle_non_text_key(&event.logical_key, ctrl, shift, prefs) {
            return ev;
        }
        match self.focused {
            FocusedControl::SpeedInput(idx) => {
                let res = self.speed_inputs[idx].handle_key(event, ctrl);
                self.apply_speed_edit(idx, res.text_changed, res.redraw, prefs)
            }
            FocusedControl::CustomUrl if prefs.search_engine == SearchEngine::Custom => {
                let res = self.custom_input.handle_key(event, ctrl);
                if res.text_changed {
                    self.apply_custom_url(prefs);
                    SettingsEvent::Changed
                } else if res.redraw {
                    SettingsEvent::Redraw
                } else {
                    SettingsEvent::Handled
                }
            }
            _ => SettingsEvent::Handled,
        }
    }

    /// Handle navigation and activation keys; returns `None` when the key belongs to text editing.
    fn handle_non_text_key(
        &mut self,
        key: &Key,
        ctrl: bool,
        shift: bool,
        prefs: &mut Prefs,
    ) -> Option<SettingsEvent> {
        if matches!(key, Key::Named(NamedKey::Escape)) {
            return Some(SettingsEvent::Closed);
        }
        if !ctrl && matches!(key, Key::Named(NamedKey::Tab)) {
            self.cycle_focus(shift, prefs);
            return Some(SettingsEvent::Redraw);
        }
        match self.focused {
            FocusedControl::SpeedInput(idx) => {
                if !ctrl && matches!(key, Key::Named(NamedKey::Enter)) {
                    return Some(self.commit_speed_enter(idx, prefs));
                }
                if !ctrl && matches!(key, Key::Named(NamedKey::ArrowUp)) {
                    return Some(self.step_speed(idx, true, prefs));
                }
                if !ctrl && matches!(key, Key::Named(NamedKey::ArrowDown)) {
                    return Some(self.step_speed(idx, false, prefs));
                }
                None
            }
            FocusedControl::CustomUrl => None,
            FocusedControl::Toggle(idx) => {
                if !ctrl && is_activate_key(key) {
                    flip_toggle(prefs, idx);
                    return Some(SettingsEvent::Changed);
                }
                Some(SettingsEvent::Handled)
            }
            FocusedControl::ThemeRadio(idx) => {
                if !ctrl && is_activate_key(key) {
                    prefs.reading_mode = THEME_MODES[idx].0;
                    return Some(SettingsEvent::Changed);
                }
                Some(SettingsEvent::Handled)
            }
            FocusedControl::ResetBtn(idx) => {
                if !ctrl && is_activate_key(key) {
                    self.reset_speed(idx, prefs);
                    return Some(SettingsEvent::Changed);
                }
                Some(SettingsEvent::Handled)
            }
            FocusedControl::SearchRadio(idx) => {
                if !ctrl && is_activate_key(key) {
                    self.select_search_engine(idx, prefs);
                    return Some(SettingsEvent::Changed);
                }
                Some(SettingsEvent::Handled)
            }
            FocusedControl::None => Some(SettingsEvent::Handled),
        }
    }

    fn apply_speed_edit(
        &mut self,
        idx: usize,
        text_changed: bool,
        redraw: bool,
        prefs: &mut Prefs,
    ) -> SettingsEvent {
        if text_changed {
            match parse_sensitivity_input(&self.speed_inputs[idx].text) {
                Ok(val) => {
                    set_speed_val(prefs, idx, val);
                    self.speed_errors[idx] = None;
                    self.ensure_focused_visible(prefs);
                    return SettingsEvent::Changed;
                }
                Err(msg) => {
                    self.speed_errors[idx] = Some(msg);
                    self.ensure_focused_visible(prefs);
                    return SettingsEvent::Redraw;
                }
            }
        }
        if redraw {
            SettingsEvent::Redraw
        } else {
            SettingsEvent::Handled
        }
    }

    fn commit_speed_enter(&mut self, idx: usize, prefs: &mut Prefs) -> SettingsEvent {
        match parse_sensitivity_input(&self.speed_inputs[idx].text) {
            Ok(val) => {
                set_speed_val(prefs, idx, val);
                self.speed_inputs[idx].set_text(&format!("{:.2}x", val));
                self.speed_errors[idx] = None;
                SettingsEvent::Changed
            }
            Err(msg) => {
                self.speed_errors[idx] = Some(msg);
                self.ensure_focused_visible(prefs);
                SettingsEvent::Redraw
            }
        }
    }

    fn step_speed(&mut self, idx: usize, up: bool, prefs: &mut Prefs) -> SettingsEvent {
        let base = parse_sensitivity_input(&self.speed_inputs[idx].text)
            .unwrap_or_else(|_| get_speed_val(prefs, idx));
        let delta = if up { SENSITIVITY_STEP } else { -SENSITIVITY_STEP };
        let next = (((base + delta) * 100.0).round() / 100.0).clamp(MIN_SENSITIVITY, MAX_SENSITIVITY);
        set_speed_val(prefs, idx, next);
        self.speed_inputs[idx].set_text(&format!("{:.2}x", next));
        self.speed_errors[idx] = None;
        SettingsEvent::Changed
    }

    fn reset_speed(&mut self, idx: usize, prefs: &mut Prefs) {
        set_speed_val(prefs, idx, 1.0);
        self.speed_inputs[idx].set_text("1.00x");
        self.speed_errors[idx] = None;
    }

    fn select_search_engine(&mut self, idx: usize, prefs: &mut Prefs) {
        prefs.search_engine = SearchEngine::ALL[idx];
        if prefs.search_engine == SearchEngine::Custom {
            self.apply_custom_url(prefs);
        } else {
            self.custom_error = None;
        }
    }

    fn apply_custom_url(&mut self, prefs: &mut Prefs) {
        let txt = self.custom_input.text.trim().to_string();
        match search_web::validate_custom_template(&txt) {
            Ok(()) => {
                self.custom_error = None;
                prefs.custom_search_url = txt;
            }
            Err(msg) => {
                self.custom_error = Some(msg);
            }
        }
    }

    fn set_focus(&mut self, next: FocusedControl, prefs: &Prefs) {
        if self.focused == next {
            return;
        }
        if let FocusedControl::SpeedInput(old_idx) = self.focused {
            self.speed_inputs[old_idx].blur();
            match parse_sensitivity_input(&self.speed_inputs[old_idx].text) {
                Ok(val) => {
                    self.speed_inputs[old_idx].set_text(&format!("{:.2}x", val));
                    self.speed_errors[old_idx] = None;
                }
                Err(_) => {
                    let cur = get_speed_val(prefs, old_idx);
                    self.speed_inputs[old_idx].set_text(&format!("{:.2}x", cur));
                    self.speed_errors[old_idx] = None;
                }
            }
        }
        for (i, inp) in self.speed_inputs.iter_mut().enumerate() {
            if next != FocusedControl::SpeedInput(i) {
                inp.blur();
            }
        }
        if next != FocusedControl::CustomUrl {
            self.custom_input.blur();
        }
        self.focused = next;
    }

    fn cycle_focus(&mut self, backward: bool, prefs: &Prefs) {
        let is_custom = prefs.search_engine == SearchEngine::Custom;
        let mut order = Vec::with_capacity(16);
        order.push(FocusedControl::Toggle(0));
        order.push(FocusedControl::Toggle(1));
        for i in 0..THEME_MODES.len() {
            order.push(FocusedControl::ThemeRadio(i));
        }
        for i in 0..4 {
            order.push(FocusedControl::SpeedInput(i));
            order.push(FocusedControl::ResetBtn(i));
        }
        for i in 0..SearchEngine::ALL.len() {
            order.push(FocusedControl::SearchRadio(i));
        }
        if is_custom {
            order.push(FocusedControl::CustomUrl);
        }

        let next = match order.iter().position(|&c| c == self.focused) {
            Some(pos) => {
                if backward {
                    order[(pos + order.len() - 1) % order.len()]
                } else {
                    order[(pos + 1) % order.len()]
                }
            }
            None => {
                if backward {
                    order[order.len() - 1]
                } else {
                    order[0]
                }
            }
        };

        self.set_focus(next, prefs);
        match next {
            FocusedControl::SpeedInput(i) => self.speed_inputs[i].focus_select_all(),
            FocusedControl::CustomUrl => self.custom_input.focus_select_all(),
            _ => {}
        }
        self.ensure_focused_visible(prefs);
    }

    fn ensure_focused_visible(&mut self, prefs: &Prefs) {
        let (win_w, win_h, scale) = self.last_viewport.unwrap_or((1280, 800, 1.0));
        let g = compute_geom(win_w, win_h, scale, prefs, &self.speed_errors, self.custom_error);
        let max_scroll = g.total_content_h.saturating_sub(g.content_area.h) as f32;
        if max_scroll <= 0.0 {
            self.scroll_px = 0.0;
            return;
        }
        let Some((y, h)) = focused_virtual_span(&g, self.focused) else {
            return;
        };
        let pad = (6.0 * scale).round() as u32;
        let top = y.saturating_sub(pad);
        let bot = (y + h + pad).min(g.total_content_h);
        let cur = self.scroll_px.clamp(0.0, max_scroll);
        let cur_u = cur.round() as u32;
        if top < cur_u {
            self.scroll_px = (top as f32).clamp(0.0, max_scroll);
        } else if bot > cur_u + g.content_area.h {
            self.scroll_px = (bot.saturating_sub(g.content_area.h) as f32).clamp(0.0, max_scroll);
        }
    }

    /// Scroll the Settings body vertically when content overflows the panel height.
    pub fn on_wheel(
        &mut self,
        delta_lines: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        prefs: &Prefs,
    ) -> bool {
        self.last_viewport = Some((win_w, win_h, scale));
        let g = compute_geom(win_w, win_h, scale, prefs, &self.speed_errors, self.custom_error);
        let max_scroll = g.total_content_h.saturating_sub(g.content_area.h) as f32;
        if max_scroll <= 0.0 {
            self.scroll_px = 0.0;
            return false;
        }
        let step = (delta_lines as f32) * (32.0 * scale as f32);
        let next = (self.scroll_px - step).clamp(0.0, max_scroll);
        if (next - self.scroll_px).abs() < 0.5 {
            return false;
        }
        self.scroll_px = next;
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_mouse_down(
        &mut self,
        button: MouseButton,
        cx: f64,
        cy: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        prefs: &mut Prefs,
        text: Option<&mut TextRenderer>,
    ) -> SettingsEvent {
        if button != MouseButton::Left {
            return SettingsEvent::Handled;
        }
        self.last_viewport = Some((win_w, win_h, scale));
        let g = compute_geom(win_w, win_h, scale, prefs, &self.speed_errors, self.custom_error);
        let max_scroll = g.total_content_h.saturating_sub(g.content_area.h) as f32;
        self.scroll_px = self.scroll_px.clamp(0.0, max_scroll);

        if !g.panel.contains(cx, cy) {
            self.set_focus(FocusedControl::None, prefs);
            return SettingsEvent::Outside;
        }
        if g.close_btn.contains(cx, cy) {
            self.set_focus(FocusedControl::None, prefs);
            return SettingsEvent::Closed;
        }
        if !g.content_area.contains(cx, cy) {
            self.set_focus(FocusedControl::None, prefs);
            return SettingsEvent::Redraw;
        }

        let scroll_y = self.scroll_px.round() as f64;
        let bx = cx - g.content_area.x as f64;
        let by = cy - g.content_area.y as f64 + scroll_y;

        if let Some(cb) = g.custom_box {
            if cb.contains(bx, by) {
                self.set_focus(FocusedControl::CustomUrl, prefs);
                self.custom_input.click(bx, cb, scale, text);
                return SettingsEvent::Redraw;
            }
        }

        for (i, row) in g.speeds.iter().enumerate() {
            if row.input.contains(bx, by) {
                if self.focused == FocusedControl::SpeedInput(i) {
                    self.speed_inputs[i].click(bx, row.input, scale, text);
                } else {
                    self.set_focus(FocusedControl::SpeedInput(i), prefs);
                    self.speed_inputs[i].focus_select_all();
                }
                return SettingsEvent::Redraw;
            }
            if row.reset.contains(bx, by) {
                self.set_focus(FocusedControl::ResetBtn(i), prefs);
                self.reset_speed(i, prefs);
                return SettingsEvent::Changed;
            }
        }

        for (i, t) in g.toggles.iter().enumerate() {
            if t.row.contains(bx, by) {
                self.set_focus(FocusedControl::Toggle(i), prefs);
                flip_toggle(prefs, i);
                return SettingsEvent::Changed;
            }
        }

        for (i, r) in g.theme_radios.iter().enumerate() {
            if r.contains(bx, by) {
                self.set_focus(FocusedControl::ThemeRadio(i), prefs);
                prefs.reading_mode = THEME_MODES[i].0;
                return SettingsEvent::Changed;
            }
        }

        for (i, r) in g.radios.iter().enumerate() {
            if r.contains(bx, by) {
                self.set_focus(FocusedControl::SearchRadio(i), prefs);
                self.select_search_engine(i, prefs);
                return SettingsEvent::Changed;
            }
        }

        if g.update_btn.contains(bx, by) {
            let _ = crate::menu::open_external_url(None, GITHUB_RELEASES_URL);
            return SettingsEvent::Handled;
        }

        self.set_focus(FocusedControl::None, prefs);
        SettingsEvent::Redraw
    }

    pub fn clear_hover(&mut self) -> bool {
        let had = self.hover_close
            || self.hover_toggle.is_some()
            || self.hover_theme.is_some()
            || self.hover_speed_input.is_some()
            || self.hover_reset.is_some()
            || self.hover_radio.is_some()
            || self.hover_custom_input
            || self.hover_update;
        self.hover_close = false;
        self.hover_toggle = None;
        self.hover_theme = None;
        self.hover_speed_input = None;
        self.hover_reset = None;
        self.hover_radio = None;
        self.hover_custom_input = false;
        self.hover_update = false;
        had
    }

    pub fn on_mouse_move(
        &mut self,
        cx: f64,
        cy: f64,
        win_w: u32,
        win_h: u32,
        scale: f64,
        prefs: &Prefs,
    ) -> SettingsHoverResult {
        self.last_viewport = Some((win_w, win_h, scale));
        let g = compute_geom(win_w, win_h, scale, prefs, &self.speed_errors, self.custom_error);
        let max_scroll = g.total_content_h.saturating_sub(g.content_area.h) as f32;
        self.scroll_px = self.scroll_px.clamp(0.0, max_scroll);

        let hc = g.close_btn.contains(cx, cy);
        let (ht, hth, hsi, hr, hrad, hci) = if g.content_area.contains(cx, cy) {
            let bx = cx - g.content_area.x as f64;
            let by = cy - g.content_area.y as f64 + self.scroll_px.round() as f64;
            (
                g.toggles.iter().position(|t| t.row.contains(bx, by)),
                g.theme_radios.iter().position(|r| r.contains(bx, by)),
                g.speeds.iter().position(|s| s.input.contains(bx, by)),
                g.speeds.iter().position(|s| s.reset.contains(bx, by)),
                g.radios.iter().position(|r| r.contains(bx, by)),
                g.custom_box.is_some_and(|cb| cb.contains(bx, by)),
            )
        } else {
            (None, None, None, None, None, false)
        };

        let redraw = hc != self.hover_close
            || ht != self.hover_toggle
            || hth != self.hover_theme
            || hsi != self.hover_speed_input
            || hr != self.hover_reset
            || hrad != self.hover_radio
            || hci != self.hover_custom_input;
        self.hover_close = hc;
        self.hover_toggle = ht;
        self.hover_theme = hth;
        self.hover_speed_input = hsi;
        self.hover_reset = hr;
        self.hover_radio = hrad;
        self.hover_custom_input = hci;

        SettingsHoverResult {
            redraw,
            over_text_input: hsi.is_some() || hci,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        buf: &mut [u32],
        win_w: u32,
        win_h: u32,
        scale: f64,
        prefs: &Prefs,
        mut text: Option<&mut TextRenderer>,
    ) {
        self.last_viewport = Some((win_w, win_h, scale));
        let g = compute_geom(win_w, win_h, scale, prefs, &self.speed_errors, self.custom_error);
        let max_scroll = g.total_content_h.saturating_sub(g.content_area.h) as f32;
        self.scroll_px = self.scroll_px.clamp(0.0, max_scroll);

        toolpanel::fill_rounded_rect_border(buf, win_w, win_h, g.panel, (6.0 * scale) as f32, PANEL_BG, PANEL_BORDER);

        // Pinned header (title + close X + bottom separator).
        let close_bg = if self.hover_close { HOVER_BG } else { SURFACE_ALT };
        let close_border = if self.hover_close { ACCENT_COLOR } else { PANEL_BORDER };
        icons::fill_aa_rounded_rect_border(buf, win_w, win_h, g.close_btn, (4.0 * scale) as f32, close_bg, close_border);
        icons::draw_aa_close_x(buf, win_w, win_h, g.close_btn, scale, TEXT_MAIN);
        let pad = (14.0 * scale).round() as u32;
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_text_in_rect(
                buf,
                win_w,
                win_h,
                (g.panel.x + pad) as i32,
                g.header.y as i32,
                g.panel.w.saturating_sub(pad * 2 + g.close_btn.w),
                g.header.h,
                "Settings",
                (15.0 * scale) as f32,
                TEXT_MAIN,
                false,
                false,
            );
        }
        fill_rect(
            buf,
            win_w,
            win_h,
            g.header.x + pad.saturating_sub(1),
            g.content_area.y.saturating_sub(1),
            g.header.w.saturating_sub(pad.saturating_sub(1) * 2),
            1,
            SEP_COLOR,
        );

        // Render scrollable body into offscreen scratch buffer and blit clipped to `g.content_area`.
        let ca = g.content_area;
        if ca.w > 0 && ca.h > 0 {
            let body_w = ca.w;
            let body_h = g.total_content_h.max(ca.h);
            let needed = body_w as usize * body_h as usize;
            self.scroll_buf.resize(needed, PANEL_BG);
            if self.scroll_buf.capacity() > needed.saturating_mul(2) {
                self.scroll_buf.shrink_to(needed);
            }
            self.scroll_buf[..needed].fill(PANEL_BG);

            self.draw_body(body_w, body_h, scale, prefs, &g, text);

            let scroll_y = self.scroll_px.round() as u32;
            let copy_w = ca.w.min(win_w.saturating_sub(ca.x)) as usize;
            let copy_h = ca.h.min(win_h.saturating_sub(ca.y));
            for row in 0..copy_h {
                let src_y = scroll_y + row;
                if src_y >= body_h {
                    break;
                }
                let src_start = src_y as usize * body_w as usize;
                let dst_start = (ca.y + row) as usize * win_w as usize + ca.x as usize;
                if dst_start + copy_w <= buf.len() && src_start + copy_w <= self.scroll_buf.len() {
                    buf[dst_start..dst_start + copy_w]
                        .copy_from_slice(&self.scroll_buf[src_start..src_start + copy_w]);
                }
            }

            if max_scroll > 0.0 {
                draw_scrollbar(buf, win_w, win_h, scale, ca, self.scroll_px, g.total_content_h);
            }
        }
    }

    fn draw_body(
        &mut self,
        bw: u32,
        bh: u32,
        scale: f64,
        prefs: &Prefs,
        g: &PanelGeom,
        mut text: Option<&mut TextRenderer>,
    ) {
        let buf = &mut self.scroll_buf;
        let pad = (14.0 * scale).round().max(1.0) as u32;
        let left_x = pad.saturating_sub(1);
        let right_reserve = (4.0 * scale).round() as u32;
        let inner_w = bw.saturating_sub(left_x * 2 + right_reserve);
        let lbl_px = (12.5 * scale) as f32;
        let lbl_h = (18.0 * scale).round() as u32;

        // 1. Reading & Startup section
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_bold_left_in_rect(
                buf, bw, bh, left_x as i32, g.reading_hdr_y as i32, inner_w, lbl_h, "Reading & Startup", lbl_px, TEXT_MAIN,
            );
        }
        let toggle_meta = [
            (
                "Remember Last Reading Position",
                "Restore the last reading position when reopening a document.",
                prefs.remember_position,
            ),
            (
                "Reopen Previous Session's Files on Startup",
                "Automatically reopen files that were open during the previous session.",
                prefs.reopen_session,
            ),
        ];
        for (i, (title, desc, checked)) in toggle_meta.iter().enumerate() {
            draw_toggle_row(
                buf,
                bw,
                bh,
                scale,
                g.toggles[i],
                *title,
                *desc,
                *checked,
                self.hover_toggle == Some(i),
                self.focused == FocusedControl::Toggle(i),
                text.as_deref_mut(),
            );
        }

        // 2. Theme section (Normal / Dark / Sepia)
        fill_rect(buf, bw, bh, left_x, g.theme_sep_y, inner_w, 1, SEP_COLOR);
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_bold_left_in_rect(
                buf, bw, bh, left_x as i32, g.theme_hdr_y as i32, inner_w, lbl_h, "Page theme", lbl_px, TEXT_MAIN,
            );
        }
        for (i, r) in g.theme_radios.iter().enumerate() {
            let (mode, label) = THEME_MODES[i];
            draw_radio_item(
                buf,
                bw,
                bh,
                scale,
                *r,
                prefs.reading_mode == mode,
                self.hover_theme == Some(i),
                self.focused == FocusedControl::ThemeRadio(i),
                label,
                text.as_deref_mut(),
            );
        }

        // 3. Sensitivity section (compact numeric inputs + per-row Reset)
        fill_rect(buf, bw, bh, left_x, g.sens_sep_y, inner_w, 1, SEP_COLOR);
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_bold_left_in_rect(
                buf, bw, bh, left_x as i32, g.sens_hdr_y as i32, inner_w, lbl_h, "Sensitivity", lbl_px, TEXT_MAIN,
            );
        }
        let labels = [
            "Zoom speed - mouse wheel",
            "Zoom speed - touchpad pinch",
            "Scroll speed - mouse wheel",
            "Scroll speed - touchpad",
        ];
        let rad = (4.0 * scale) as f32;
        let err_px = (11.0 * scale) as f32;
        for (i, row) in g.speeds.iter().enumerate() {
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(
                    buf,
                    bw,
                    bh,
                    row.label.x as i32,
                    row.label.y as i32,
                    row.label.w,
                    row.label.h,
                    labels[i],
                    lbl_px,
                    TEXT_MAIN,
                    false,
                    true,
                );
            }

            self.speed_inputs[i].draw(buf, bw, bh, scale, row.input, text.as_deref_mut());

            let reset_hovered = self.hover_reset == Some(i);
            let reset_focused = self.focused == FocusedControl::ResetBtn(i);
            let r_bg = if reset_hovered { HOVER_BG } else { SURFACE_ALT };
            let r_border = if reset_focused { ACCENT_COLOR } else if reset_hovered { TEXT_MUTED } else { PANEL_BORDER };
            let r_col = if reset_hovered || reset_focused { TEXT_MAIN } else { TEXT_MUTED };
            icons::fill_aa_rounded_rect_border(buf, bw, bh, row.reset, rad, r_bg, r_border);
            if let Some(tr) = text.as_deref_mut() {
                tr.draw_text_in_rect(
                    buf,
                    bw,
                    bh,
                    row.reset.x as i32,
                    row.reset.y as i32,
                    row.reset.w,
                    row.reset.h,
                    "Reset",
                    (11.5 * scale) as f32,
                    r_col,
                    true,
                    false,
                );
            }

            if let (Some(err_rect), Some(err), Some(tr)) = (row.error, self.speed_errors[i], text.as_deref_mut()) {
                tr.draw_text_in_rect(
                    buf,
                    bw,
                    bh,
                    err_rect.x as i32,
                    err_rect.y as i32,
                    err_rect.w,
                    err_rect.h,
                    err,
                    err_px,
                    TEXT_ERR,
                    false,
                    false,
                );
            }
        }

        // 3. Search engine section
        fill_rect(buf, bw, bh, left_x, g.search_sep_y, inner_w, 1, SEP_COLOR);
        if let Some(tr) = text.as_deref_mut() {
            tr.draw_bold_left_in_rect(
                buf, bw, bh, left_x as i32, g.search_hdr_y as i32, inner_w, lbl_h, "Search engine", lbl_px, TEXT_MAIN,
            );
        }
        for (i, r) in g.radios.iter().enumerate() {
            let selected = prefs.search_engine == SearchEngine::ALL[i];
            draw_radio_item(
                buf,
                bw,
                bh,
                scale,
                *r,
                selected,
                self.hover_radio == Some(i),
                self.focused == FocusedControl::SearchRadio(i),
                SearchEngine::ALL[i].label(),
                text.as_deref_mut(),
            );
        }
        if let Some(cb) = g.custom_box {
            self.custom_input.draw(buf, bw, bh, scale, cb, text.as_deref_mut());
            if let (Some(ey), Some(err), Some(tr)) = (g.custom_err_y, self.custom_error, text.as_deref_mut()) {
                tr.draw_text_in_rect(
                    buf,
                    bw,
                    bh,
                    cb.x as i32,
                    ey as i32,
                    cb.w,
                    lbl_h,
                    err,
                    err_px,
                    TEXT_ERR,
                    false,
                    false,
                );
            }
        }
        fill_rect(buf, bw, bh, left_x, g.update_sep_y, inner_w, 1, SEP_COLOR);
        let btn = g.update_btn;
        let bg = if self.hover_update { HOVER_BG } else { SURFACE_ALT };
        let rad = (4.0 * scale) as f32;
        toolpanel::fill_rounded_rect(buf, bw, bh, btn, rad, bg);
        if let Some(tr) = text {
            tr.draw_text_in_rect(
                buf,
                bw,
                bh,
                btn.x as i32,
                btn.y as i32,
                btn.w,
                btn.h,
                "Check for updates",
                lbl_px,
                TEXT_MAIN,
                false,
                true,
            );
        }
    }
}

fn is_activate_key(key: &Key) -> bool {
    matches!(key, Key::Named(NamedKey::Space) | Key::Named(NamedKey::Enter))
        || matches!(key, Key::Character(s) if s == " ")
}

fn flip_toggle(prefs: &mut Prefs, idx: usize) {
    if idx == 0 {
        prefs.remember_position = !prefs.remember_position;
    } else {
        prefs.reopen_session = !prefs.reopen_session;
    }
}

fn get_speed_val(prefs: &Prefs, idx: usize) -> f32 {
    match idx {
        0 => prefs.zoom_wheel_speed,
        1 => prefs.zoom_pinch_speed,
        2 => prefs.scroll_wheel_speed,
        _ => prefs.scroll_touchpad_speed,
    }
}

fn set_speed_val(prefs: &mut Prefs, idx: usize, v: f32) {
    let c = v.clamp(MIN_SENSITIVITY, MAX_SENSITIVITY);
    match idx {
        0 => prefs.zoom_wheel_speed = c,
        1 => prefs.zoom_pinch_speed = c,
        2 => prefs.scroll_wheel_speed = c,
        _ => prefs.scroll_touchpad_speed = c,
    }
}

fn focused_virtual_span(g: &PanelGeom, focused: FocusedControl) -> Option<(u32, u32)> {
    match focused {
        FocusedControl::None => None,
        FocusedControl::Toggle(i) => g.toggles.get(i).map(|t| (t.row.y, t.row.h)),
        FocusedControl::ThemeRadio(i) => g.theme_radios.get(i).map(|r| (r.y, r.h)),
        FocusedControl::SpeedInput(i) | FocusedControl::ResetBtn(i) => {
            g.speeds.get(i).map(|s| {
                let bot = s.error.map_or(s.row.y + s.row.h, |e| e.y + e.h);
                (s.row.y, bot.saturating_sub(s.row.y))
            })
        }
        FocusedControl::SearchRadio(i) => g.radios.get(i).map(|r| (r.y, r.h)),
        FocusedControl::CustomUrl => g.custom_box.map(|cb| {
            let extra = g.custom_err_y.map_or(0, |ey| (ey + cb.h).saturating_sub(cb.y + cb.h));
            (cb.y, cb.h + extra)
        }),
    }
}

fn compute_geom(
    win_w: u32,
    win_h: u32,
    scale: f64,
    prefs: &Prefs,
    speed_errors: &[Option<&'static str>; 4],
    custom_error: Option<&'static str>,
) -> PanelGeom {
    let s = |v: f64| (v * scale).round().max(1.0) as u32;
    let pw = s(490.0).min(win_w.saturating_sub(16)).max(240);
    let pad = s(14.0);
    let header_h = s(38.0);
    let close_sz = s(22.0);
    let bot_margin = s(5.0);

    let ca_w = pw.saturating_sub(2);
    let left_x = pad.saturating_sub(1);
    let right_reserve = s(4.0);
    let inner_w = ca_w.saturating_sub(left_x * 2 + right_reserve);

    let mut cy = s(8.0);
    let reading_hdr_y = cy;
    cy = reading_hdr_y + s(21.0);

    let toggle_h = s(34.0);
    let pill_w = s(36.0);
    let pill_h = s(20.0);
    let mut toggles = [ToggleRow { row: RectPx::ZERO, pill: RectPx::ZERO }; 2];
    for (i, slot) in toggles.iter_mut().enumerate() {
        let row = RectPx { x: left_x, y: cy, w: inner_w, h: toggle_h };
        let pill = RectPx {
            x: row.x + row.w.saturating_sub(pill_w + s(6.0)),
            y: row.y + row.h.saturating_sub(pill_h) / 2,
            w: pill_w,
            h: pill_h,
        };
        *slot = ToggleRow { row, pill };
        cy += toggle_h + if i == 0 { s(4.0) } else { 0 };
    }

    let theme_sep_y = cy + s(8.0);
    let theme_hdr_y = theme_sep_y + s(6.0);
    cy = theme_hdr_y + s(21.0);
    let theme_rh = s(24.0);
    let mut theme_radios = [RectPx::ZERO; 3];
    let theme_item_w = (inner_w / 3).max(s(76.0));
    let mut trx = left_x;
    for slot in &mut theme_radios {
        *slot = RectPx { x: trx, y: cy, w: theme_item_w.min(inner_w), h: theme_rh };
        trx += theme_item_w;
    }
    cy += theme_rh;

    let sens_sep_y = cy + s(8.0);
    let sens_hdr_y = sens_sep_y + s(6.0);
    cy = sens_hdr_y + s(21.0);

    let row_h = s(28.0);
    let box_h = s(24.0);
    let gap = s(8.0);
    let two_line_speed = inner_w < s(220.0);
    let mut speeds = [SpeedRowGeom {
        row: RectPx::ZERO,
        label: RectPx::ZERO,
        input: RectPx::ZERO,
        reset: RectPx::ZERO,
        error: None,
    }; 4];
    for (i, slot) in speeds.iter_mut().enumerate() {
        let (row, label, input, reset) = if two_line_speed {
            let lbl_h = s(18.0);
            let sub_gap = s(2.0);
            let total_h = lbl_h + sub_gap + box_h;
            let reset_w = s(48.0).min(inner_w / 3);
            let input_w = s(74.0).min(inner_w.saturating_sub(reset_w + gap));
            let row = RectPx { x: left_x, y: cy, w: inner_w, h: total_h };
            let label = RectPx { x: left_x, y: cy, w: inner_w, h: lbl_h };
            let ctrl_y = cy + lbl_h + sub_gap;
            let reset = RectPx {
                x: left_x + inner_w.saturating_sub(reset_w),
                y: ctrl_y,
                w: reset_w,
                h: box_h,
            };
            let input = RectPx {
                x: left_x,
                y: ctrl_y,
                w: input_w,
                h: box_h,
            };
            cy += total_h;
            (row, label, input, reset)
        } else {
            let reset_w = s(48.0).min(inner_w / 4);
            let input_w = s(74.0).min(inner_w / 2);
            let row = RectPx { x: left_x, y: cy, w: inner_w, h: row_h };
            let reset = RectPx {
                x: left_x + inner_w.saturating_sub(reset_w),
                y: cy + row_h.saturating_sub(box_h) / 2,
                w: reset_w,
                h: box_h,
            };
            let input = RectPx {
                x: reset.x.saturating_sub(gap + input_w),
                y: cy + row_h.saturating_sub(box_h) / 2,
                w: input_w,
                h: box_h,
            };
            let label = RectPx {
                x: left_x,
                y: cy,
                w: input.x.saturating_sub(left_x + gap),
                h: row_h,
            };
            cy += row_h;
            (row, label, input, reset)
        };
        let error = if speed_errors[i].is_some() {
            let err_h = s(15.0);
            let er = RectPx { x: left_x, y: cy, w: inner_w, h: err_h };
            cy += err_h + s(2.0);
            Some(er)
        } else {
            if i < 3 {
                cy += s(3.0);
            }
            None
        };
        *slot = SpeedRowGeom { row, label, input, reset, error };
    }

    let search_sep_y = cy + s(8.0);
    let search_hdr_y = search_sep_y + s(6.0);
    cy = search_hdr_y + s(21.0);

    let rh = s(24.0);
    let mut widths = [0u32; 5];
    let mut total_w = 0u32;
    let circle_pad = s(22.0);
    for (i, eng) in SearchEngine::ALL.iter().enumerate() {
        let w = circle_pad + s(eng.label().len() as f64 * 7.0) + s(6.0);
        widths[i] = w;
        total_w += w;
    }
    let mut radios = [RectPx::ZERO; 5];
    if total_w <= inner_w {
        let radio_gap = (inner_w - total_w) / 4;
        let mut rx = left_x;
        for (i, r) in radios.iter_mut().enumerate() {
            *r = RectPx { x: rx, y: cy, w: widths[i], h: rh };
            rx += widths[i] + radio_gap;
        }
    } else {
        let min_gap = s(6.0);
        let row_gap = s(4.0);
        let mut rx = left_x;
        for (i, r) in radios.iter_mut().enumerate() {
            let item_w = widths[i].min(inner_w).max(1);
            if rx > left_x && rx + item_w > left_x + inner_w {
                rx = left_x;
                cy += rh + row_gap;
            }
            *r = RectPx { x: rx, y: cy, w: item_w, h: rh };
            rx += item_w + min_gap;
        }
    }
    cy += rh;

    let is_custom = prefs.search_engine == SearchEngine::Custom;
    let mut custom_err_y = None;
    let custom_box = if is_custom {
        let cb = RectPx { x: left_x, y: cy + s(6.0), w: inner_w, h: s(24.0) };
        cy = cb.y + cb.h;
        if custom_error.is_some() {
            custom_err_y = Some(cy + s(3.0));
            cy += s(18.0);
        }
        Some(cb)
    } else {
        None
    };

    let update_sep_y = cy + s(8.0);
    let btn_w = s(148.0).min(inner_w);
    let btn_h = s(26.0);
    let update_btn = RectPx { x: left_x, y: update_sep_y + s(10.0), w: btn_w, h: btn_h };
    cy = update_btn.y + update_btn.h + s(6.0);
    let total_content_h = cy;

    let ideal_ph = header_h + total_content_h + bot_margin;
    let ph = ideal_ph.min(win_h.saturating_sub(16)).max(180);
    let px = win_w.saturating_sub(pw) / 2;
    let py = win_h.saturating_sub(ph) / 2;

    let header = RectPx {
        x: px + 1,
        y: py + 1,
        w: pw.saturating_sub(2),
        h: header_h.saturating_sub(1),
    };
    let close_btn = RectPx {
        x: px + pw - pad - close_sz,
        y: py + header_h.saturating_sub(close_sz) / 2,
        w: close_sz,
        h: close_sz,
    };
    let content_area = RectPx {
        x: px + 1,
        y: py + header_h,
        w: ca_w,
        h: (py + ph).saturating_sub(py + header_h + bot_margin),
    };

    PanelGeom {
        panel: RectPx { x: px, y: py, w: pw, h: ph },
        header,
        close_btn,
        content_area,
        total_content_h,
        reading_hdr_y,
        toggles,
        theme_sep_y,
        theme_hdr_y,
        theme_radios,
        sens_sep_y,
        sens_hdr_y,
        speeds,
        search_sep_y,
        search_hdr_y,
        radios,
        custom_box,
        custom_err_y,
        update_sep_y,
        update_btn,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_row(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    t: ToggleRow,
    title: &str,
    desc: &str,
    checked: bool,
    hovered: bool,
    focused: bool,
    text: Option<&mut TextRenderer>,
) {
    let rad = (4.0 * scale) as f32;
    if focused {
        let bg = if hovered { HOVER_BG } else { PANEL_BG };
        icons::fill_aa_rounded_rect_border(buf, win_w, win_h, t.row, rad, bg, ACCENT_COLOR);
    } else if hovered {
        icons::fill_aa_rounded_rect_border(buf, win_w, win_h, t.row, rad, HOVER_BG, PANEL_BORDER);
    }
    let off_border = if hovered || focused { TEXT_MUTED } else { PANEL_BORDER };
    icons::draw_aa_toggle_pill(
        buf,
        win_w,
        win_h,
        t.pill,
        scale,
        checked,
        ACCENT_COLOR,
        TRACK_BG,
        off_border,
        KNOB_COLOR,
    );

    if let Some(tr) = text {
        let pad_x = (6.0 * scale).round() as u32;
        let tx = (t.row.x + pad_x) as i32;
        let tw = t.pill.x.saturating_sub(t.row.x + pad_x + (10.0 * scale).round() as u32);
        let title_h = (17.0 * scale).round() as u32;
        let desc_h = (15.0 * scale).round() as u32;
        tr.draw_text_in_rect(
            buf,
            win_w,
            win_h,
            tx,
            (t.row.y + (2.0 * scale).round() as u32) as i32,
            tw,
            title_h,
            title,
            (12.5 * scale) as f32,
            TEXT_MAIN,
            false,
            true,
        );
        tr.draw_text_in_rect(
            buf,
            win_w,
            win_h,
            tx,
            (t.row.y + (18.0 * scale).round() as u32) as i32,
            tw,
            desc_h,
            desc,
            (11.0 * scale) as f32,
            TEXT_MUTED,
            false,
            true,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_radio_item(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    r: RectPx,
    selected: bool,
    hovered: bool,
    focused: bool,
    label: &str,
    text: Option<&mut TextRenderer>,
) {
    if r.w == 0 || r.h == 0 {
        return;
    }
    let rad_box = (4.0 * scale) as f32;
    if focused {
        let bg = if hovered { HOVER_BG } else { PANEL_BG };
        icons::fill_aa_rounded_rect_border(buf, win_w, win_h, r, rad_box, bg, ACCENT_COLOR);
    } else if hovered {
        icons::fill_aa_rounded_rect(buf, win_w, win_h, r, rad_box, HOVER_BG);
    }
    let rad_r = (5.0 * scale as f32).max(3.8);
    let stroke = (1.5 * scale as f32).max(1.1);
    let cx = r.x as f32 + rad_r + (4.0 * scale as f32);
    let cy = r.y as f32 + r.h as f32 * 0.5;
    let ring_c = if selected { ACCENT_COLOR } else if hovered || focused { TEXT_MAIN } else { TEXT_MUTED };
    icons::draw_aa_ring(buf, win_w, win_h, cx, cy, rad_r, stroke, ring_c);
    if selected {
        icons::draw_aa_disc(buf, win_w, win_h, cx, cy, (rad_r * 0.50).max(1.6), ACCENT_COLOR);
    }
    if let Some(tr) = text {
        let tx = (cx + rad_r + (4.0 * scale as f32)) as i32;
        let tw = (r.x + r.w).saturating_sub(tx as u32);
        tr.draw_text_in_rect(
            buf,
            win_w,
            win_h,
            tx,
            r.y as i32,
            tw,
            r.h,
            label,
            (11.5 * scale) as f32,
            TEXT_MAIN,
            false,
            false,
        );
    }
}

fn draw_scrollbar(
    buf: &mut [u32],
    win_w: u32,
    win_h: u32,
    scale: f64,
    ca: RectPx,
    scroll_px: f32,
    total_h: u32,
) {
    if total_h <= ca.h || ca.h < 20 {
        return;
    }
    let bar_w = (4.0 * scale).round().max(3.0) as u32;
    let bar_x = ca.x + ca.w.saturating_sub(bar_w + (3.0 * scale).round() as u32);
    let track_y = ca.y + (2.0 * scale).round() as u32;
    let track_h = ca.h.saturating_sub((4.0 * scale).round() as u32);
    fill_rect(buf, win_w, win_h, bar_x, track_y, bar_w, track_h, SCROLL_TRACK);
    let thumb_h = ((track_h as f32 * ca.h as f32 / total_h as f32).round() as u32)
        .max((20.0 * scale) as u32)
        .min(track_h);
    let max_s = (total_h - ca.h) as f32;
    let frac = if max_s > 0.0 { (scroll_px / max_s).clamp(0.0, 1.0) } else { 0.0 };
    let thumb_y = track_y + (frac * (track_h - thumb_h) as f32).round() as u32;
    toolpanel::fill_rounded_rect(
        buf,
        win_w,
        win_h,
        RectPx { x: bar_x, y: thumb_y, w: bar_w, h: thumb_h },
        2.0,
        SCROLL_THUMB,
    );
}

fn fill_rect(buf: &mut [u32], win_w: u32, win_h: u32, x: u32, y: u32, w: u32, h: u32, color: u32) {
    let x1 = (x + w).min(win_w);
    let y1 = (y + h).min(win_h);
    for row in y..y1 {
        let s = row as usize * win_w as usize + x as usize;
        let e = row as usize * win_w as usize + x1 as usize;
        if s < e && e <= buf.len() {
            buf[s..e].fill(color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rects_overlap(a: RectPx, b: RectPx) -> bool {
        a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
    }

    fn type_in_focused_speed(panel: &mut SettingsPanel, idx: usize, text: &str, prefs: &mut Prefs) -> SettingsEvent {
        panel.speed_inputs[idx].set_text(text);
        panel.apply_speed_edit(idx, true, true, prefs)
    }

    #[test]
    fn zoom_factor_and_wheel_classification_preserved() {
        assert!((zoom_step_factor(1.0) - 1.10).abs() < 1e-4);
        assert!((zoom_step_factor(0.1) - 1.025).abs() < 1e-4);
        assert!((zoom_step_factor(9.0) - 1.40).abs() < 1e-4);
        assert_eq!(classify_wheel_source(MouseScrollDelta::LineDelta(0.0, 1.0)), WheelSource::MouseWheel);
        assert_eq!(classify_wheel_source(MouseScrollDelta::LineDelta(0.0, -3.0)), WheelSource::MouseWheel);
        assert_eq!(classify_wheel_source(MouseScrollDelta::LineDelta(0.0, 0.25)), WheelSource::Touchpad);
        assert_eq!(
            classify_wheel_source(MouseScrollDelta::PixelDelta(winit::dpi::PhysicalPosition::new(0.0, 12.0))),
            WheelSource::Touchpad
        );
    }

    #[test]
    fn parse_sensitivity_validates_format_bounds_and_special_floats() {
        assert_eq!(parse_sensitivity_input("1.00x"), Ok(1.0));
        assert_eq!(parse_sensitivity_input(" 2.5 X "), Ok(2.5));
        assert_eq!(parse_sensitivity_input("0.25"), Ok(0.25));
        assert_eq!(parse_sensitivity_input("4"), Ok(4.0));
        assert_eq!(parse_sensitivity_input("1.375x"), Ok(1.375));

        for bad in [
            "",
            "   ",
            "x",
            "X",
            "abc",
            "1.0xx",
            "NaN",
            "nan",
            "inf",
            "+inf",
            "-inf",
            "infinity",
            "-infinity",
            "0.24",
            "0",
            "-1.0",
            "4.01",
            "1e40",
        ] {
            assert!(parse_sensitivity_input(bad).is_err(), "expected err for {bad:?}");
        }
    }

    #[test]
    fn reading_and_startup_toggles_layout_and_mutate_independently() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for is_custom in [false, true] {
                let mut prefs = Prefs::default();
                if is_custom {
                    prefs.search_engine = SearchEngine::Custom;
                }
                let g = compute_geom(1280, 900, scale, &prefs, &[None; 4], None);
                assert!(!rects_overlap(g.toggles[0].row, g.toggles[1].row));
                assert!(!rects_overlap(g.toggles[1].row, g.speeds[0].row));
                for i in 0..4 {
                    assert!(!rects_overlap(g.speeds[i].label, g.speeds[i].input));
                    assert!(!rects_overlap(g.speeds[i].input, g.speeds[i].reset));
                    if i < 3 {
                        assert!(!rects_overlap(g.speeds[i].row, g.speeds[i + 1].row));
                    }
                }
                assert!(!rects_overlap(g.speeds[3].row, g.radios[0]));
            }
        }

        let mut prefs = Prefs::default();
        let mut panel = SettingsPanel::new(&prefs);
        let g = compute_geom(1280, 800, 1.0, &prefs, &panel.speed_errors, panel.custom_error);

        let ev0 = panel.on_mouse_down(
            MouseButton::Left,
            (g.content_area.x + g.toggles[0].row.x + 10) as f64,
            (g.content_area.y + g.toggles[0].row.y + 10) as f64,
            1280,
            800,
            1.0,
            &mut prefs,
            None,
        );
        assert!(matches!(ev0, SettingsEvent::Changed));
        assert!(!prefs.remember_position);
        assert!(!prefs.reopen_session);

        let ev1 = panel.on_mouse_down(
            MouseButton::Left,
            (g.content_area.x + g.toggles[1].pill.x + 4) as f64,
            (g.content_area.y + g.toggles[1].pill.y + 4) as f64,
            1280,
            800,
            1.0,
            &mut prefs,
            None,
        );
        assert!(matches!(ev1, SettingsEvent::Changed));
        assert!(!prefs.remember_position);
        assert!(prefs.reopen_session);

        let hover = panel.on_mouse_move(
            (g.content_area.x + g.speeds[0].input.x + 6) as f64,
            (g.content_area.y + g.speeds[0].input.y + 6) as f64,
            1280,
            800,
            1.0,
            &prefs,
        );
        assert!(hover.redraw && hover.over_text_input);
        let mut buf = vec![0u32; 1280 * 800];
        panel.draw(&mut buf, 1280, 800, 1.0, &prefs, None);
    }

    #[test]
    fn numeric_input_click_edit_enter_blur_revert_and_reset() {
        let mut prefs = Prefs::default();
        let mut panel = SettingsPanel::new(&prefs);
        assert_eq!(panel.speed_inputs[0].text, "1.00x");

        let g = compute_geom(1280, 800, 1.0, &prefs, &panel.speed_errors, panel.custom_error);
        // Click unfocused SpeedInput(1) -> focus + select all
        let inp1 = g.speeds[1].input;
        let ev = panel.on_mouse_down(
            MouseButton::Left,
            (g.content_area.x + inp1.x + 8) as f64,
            (g.content_area.y + inp1.y + 8) as f64,
            1280,
            800,
            1.0,
            &mut prefs,
            None,
        );
        assert!(matches!(ev, SettingsEvent::Redraw));
        assert_eq!(panel.focused, FocusedControl::SpeedInput(1));
        assert!(panel.speed_inputs[1].focused);
        assert!(panel.speed_inputs[1].selected_all);

        // Click already-focused SpeedInput(1) -> places caret (clears selected_all)
        let ev_again = panel.on_mouse_down(
            MouseButton::Left,
            (g.content_area.x + inp1.x + 4) as f64,
            (g.content_area.y + inp1.y + 8) as f64,
            1280,
            800,
            1.0,
            &mut prefs,
            None,
        );
        assert!(matches!(ev_again, SettingsEvent::Redraw));
        assert!(!panel.speed_inputs[1].selected_all);

        // Valid live edit updates prefs immediately
        let ev_edit = type_in_focused_speed(&mut panel, 1, "2.5", &mut prefs);
        assert!(matches!(ev_edit, SettingsEvent::Changed));
        assert_eq!(prefs.zoom_pinch_speed, 2.5);
        assert!(panel.speed_errors[1].is_none());

        // Enter formats display text to {:.2}x
        let ev_enter = panel.handle_non_text_key(&Key::Named(NamedKey::Enter), false, false, &mut prefs);
        assert!(matches!(ev_enter, Some(SettingsEvent::Changed)));
        assert_eq!(panel.speed_inputs[1].text, "2.50x");

        // Invalid edit does NOT mutate prefs and sets inline error
        let ev_bad = type_in_focused_speed(&mut panel, 1, "9.0", &mut prefs);
        assert!(matches!(ev_bad, SettingsEvent::Redraw));
        assert_eq!(prefs.zoom_pinch_speed, 2.5);
        assert!(panel.speed_errors[1].is_some());

        // Enter on invalid keeps error and prefs unchanged
        let ev_bad_enter = panel.handle_non_text_key(&Key::Named(NamedKey::Enter), false, false, &mut prefs);
        assert!(matches!(ev_bad_enter, Some(SettingsEvent::Redraw)));
        assert_eq!(prefs.zoom_pinch_speed, 2.5);
        assert!(panel.speed_errors[1].is_some());

        // Blur (click outside input inside panel) reverts displayed text and clears error
        panel.on_mouse_down(
            MouseButton::Left,
            (g.content_area.x + 4) as f64,
            (g.content_area.y + 4) as f64,
            1280,
            800,
            1.0,
            &mut prefs,
            None,
        );
        assert_eq!(panel.focused, FocusedControl::None);
        assert_eq!(panel.speed_inputs[1].text, "2.50x");
        assert!(panel.speed_errors[1].is_none());

        // Per-setting Reset sets field back to 1.0 and text to "1.00x"
        let rst1 = g.speeds[1].reset;
        let ev_rst = panel.on_mouse_down(
            MouseButton::Left,
            (g.content_area.x + rst1.x + 6) as f64,
            (g.content_area.y + rst1.y + 6) as f64,
            1280,
            800,
            1.0,
            &mut prefs,
            None,
        );
        assert!(matches!(ev_rst, SettingsEvent::Changed));
        assert_eq!(prefs.zoom_pinch_speed, 1.0);
        assert_eq!(panel.speed_inputs[1].text, "1.00x");
    }

    #[test]
    fn keyboard_tab_cycling_arrow_stepping_and_space_isolation() {
        let mut prefs = Prefs::default();
        let mut panel = SettingsPanel::new(&prefs);

        // Tab -> Toggle(0) -> Toggle(1) -> SpeedInput(0)
        assert!(matches!(panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs), Some(SettingsEvent::Redraw)));
        assert_eq!(panel.focused, FocusedControl::Toggle(0));
        // Space activates focused toggle
        assert!(matches!(panel.handle_non_text_key(&Key::Named(NamedKey::Space), false, false, &mut prefs), Some(SettingsEvent::Changed)));
        assert!(!prefs.remember_position);

        // Tab -> Toggle(0) -> Toggle(1) -> ThemeRadio(0..3) -> SpeedInput(0)
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs);
        assert_eq!(panel.focused, FocusedControl::Toggle(1));
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs);
        assert_eq!(panel.focused, FocusedControl::ThemeRadio(0));
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs);
        assert_eq!(panel.focused, FocusedControl::ThemeRadio(1));
        assert!(matches!(panel.handle_non_text_key(&Key::Named(NamedKey::Space), false, false, &mut prefs), Some(SettingsEvent::Changed)));
        assert_eq!(prefs.reading_mode, ReadingMode::Dark);
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs);
        assert_eq!(panel.focused, FocusedControl::ThemeRadio(2));
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs);
        assert_eq!(panel.focused, FocusedControl::SpeedInput(0));
        assert!(panel.speed_inputs[0].focused);

        // Space inside SpeedInput(0) must NOT toggle any switch (returns None from non_text_key)
        assert!(panel.handle_non_text_key(&Key::Named(NamedKey::Space), false, false, &mut prefs).is_none());
        assert!(!prefs.remember_position);
        assert!(!prefs.reopen_session);

        // Up/Down steps by +/- 0.05 clamped to [0.25, 4.0]
        assert!(matches!(panel.handle_non_text_key(&Key::Named(NamedKey::ArrowUp), false, false, &mut prefs), Some(SettingsEvent::Changed)));
        assert!((prefs.zoom_wheel_speed - 1.05).abs() < 1e-4);
        assert_eq!(panel.speed_inputs[0].text, "1.05x");

        // Stepping from invalid text uses stored prefs value
        let _ = type_in_focused_speed(&mut panel, 0, "bad", &mut prefs);
        assert!(panel.speed_errors[0].is_some());
        assert!(matches!(panel.handle_non_text_key(&Key::Named(NamedKey::ArrowDown), false, false, &mut prefs), Some(SettingsEvent::Changed)));
        assert!((prefs.zoom_wheel_speed - 1.00).abs() < 1e-4);
        assert_eq!(panel.speed_inputs[0].text, "1.00x");
        assert!(panel.speed_errors[0].is_none());

        // Shift+Tab cycles backward cleanly
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, true, &mut prefs);
        assert_eq!(panel.focused, FocusedControl::ThemeRadio(2));

        // Tab to ResetBtn(0) and Space resets it
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs);
        panel.handle_non_text_key(&Key::Named(NamedKey::Tab), false, false, &mut prefs);
        assert_eq!(panel.focused, FocusedControl::ResetBtn(0));
        prefs.zoom_wheel_speed = 3.0;
        assert!(matches!(panel.handle_non_text_key(&Key::Named(NamedKey::Space), false, false, &mut prefs), Some(SettingsEvent::Changed)));
        assert_eq!(prefs.zoom_wheel_speed, 1.0);
        assert_eq!(panel.speed_inputs[0].text, "1.00x");

        // Escape returns Closed
        assert!(matches!(panel.handle_non_text_key(&Key::Named(NamedKey::Escape), false, false, &mut prefs), Some(SettingsEvent::Closed)));
    }

    #[test]
    fn wheel_scrolls_bounded_at_small_height_and_high_dpi() {
        let mut prefs = Prefs::default();
        prefs.search_engine = SearchEngine::Custom;
        let mut panel = SettingsPanel::new(&prefs);

        // At 480px window height and 2.0x scale, content overflows and wheel scrolls cleanly.
        let g = compute_geom(800, 480, 2.0, &prefs, &panel.speed_errors, panel.custom_error);
        assert!(g.total_content_h > g.content_area.h);
        assert!(panel.on_wheel(-2.0, 800, 480, 2.0, &prefs));
        let max_s = (g.total_content_h - g.content_area.h) as f32;
        assert!(panel.scroll_px > 0.0 && panel.scroll_px <= max_s);

        let mut buf = vec![0u32; 800 * 480];
        panel.draw(&mut buf, 800, 480, 2.0, &prefs, None);

        // Scrolling back up clamps to 0.0
        assert!(panel.on_wheel(100.0, 800, 480, 2.0, &prefs));
        assert_eq!(panel.scroll_px, 0.0);
        assert!(!panel.on_wheel(1.0, 800, 480, 2.0, &prefs));
    }

    #[test]
    fn custom_search_url_preserved_across_engine_switches_and_validated() {
        let mut prefs = Prefs::default();
        prefs.custom_search_url = "https://example.com/?q=%s".to_string();
        prefs.search_engine = SearchEngine::Custom;
        let mut panel = SettingsPanel::new(&prefs);
        assert!(panel.custom_error.is_none());
        assert_eq!(panel.custom_input.text, "https://example.com/?q=%s");

        // Switch to Google: preserves prefs.custom_search_url and custom_input.text
        panel.select_search_engine(0, &mut prefs);
        assert_eq!(prefs.search_engine, SearchEngine::Google);
        assert_eq!(prefs.custom_search_url, "https://example.com/?q=%s");
        assert_eq!(panel.custom_input.text, "https://example.com/?q=%s");
        assert!(panel.custom_error.is_none());

        // Switch back to Custom: still preserved and valid
        panel.select_search_engine(4, &mut prefs);
        assert_eq!(prefs.search_engine, SearchEngine::Custom);
        assert_eq!(prefs.custom_search_url, "https://example.com/?q=%s");
        assert!(panel.custom_error.is_none());

        // Empty custom URL when Custom is active surfaces validation error consistently
        let mut empty_prefs = Prefs::default();
        empty_prefs.search_engine = SearchEngine::Custom;
        let p_empty = SettingsPanel::new(&empty_prefs);
        assert!(p_empty.custom_error.is_some());
    }

    #[test]
    fn radio_ring_keeps_hover_background_transparent_and_close_x_renders() {
        let mut buf = vec![PANEL_BG; 140 * 40];
        let r = RectPx { x: 4, y: 4, w: 90, h: 24 };
        draw_radio_item(&mut buf, 140, 40, 1.0, r, false, true, false, "Bing", None);
        // Inside of the radio circle at (r.x + 9, r.y + 12) must remain HOVER_BG, never PANEL_BG.
        let cx = (r.x as f32 + 5.0 + 4.0) as usize;
        let cy = (r.y as f32 + r.h as f32 * 0.5) as usize;
        assert_eq!(buf[cy * 140 + cx], HOVER_BG);

        // Close X renders vector pixels even when TextRenderer is None.
        let prefs = Prefs::default();
        let mut panel = SettingsPanel::new(&prefs);
        let g = compute_geom(1280, 800, 1.0, &prefs, &panel.speed_errors, panel.custom_error);
        let mut pbuf = vec![0u32; 1280 * 800];
        panel.draw(&mut pbuf, 1280, 800, 1.0, &prefs, None);
        let x_mid = (g.close_btn.x + g.close_btn.w / 2) as usize;
        let y_mid = (g.close_btn.y + g.close_btn.h / 2) as usize;
        assert_eq!(pbuf[y_mid * 1280 + x_mid], TEXT_MAIN);
    }

    #[test]
    fn narrow_and_high_dpi_wraps_radios_preserves_input_width_and_allows_click() {
        for (win_w, win_h, scale) in [(320, 480, 2.0), (640, 480, 2.0), (400, 600, 1.0)] {
            let prefs = Prefs::default();
            let g = compute_geom(win_w, win_h, scale, &prefs, &[None; 4], None);
            let pad = (14.0 * scale).round().max(1.0) as u32;
            let left_x = pad.saturating_sub(1);
            let right_reserve = (4.0 * scale).round() as u32;
            let inner_w = g.content_area.w.saturating_sub(left_x * 2 + right_reserve);
            let min_input_w = (60.0 * scale).round() as u32;

            for i in 0..4 {
                assert!(
                    g.speeds[i].input.w >= min_input_w,
                    "input {i} too narrow ({}) at {win_w}x{win_h}@{scale}",
                    g.speeds[i].input.w
                );
                assert!(!rects_overlap(g.speeds[i].label, g.speeds[i].input));
                assert!(!rects_overlap(g.speeds[i].input, g.speeds[i].reset));
                assert!(!rects_overlap(g.speeds[i].label, g.speeds[i].reset));
            }

            for (i, &r) in g.radios.iter().enumerate() {
                assert!(r.w > 0 && r.h > 0, "radio {i} collapsed at {win_w}x{win_h}@{scale}");
                assert!(r.x >= left_x, "radio {i} left out of bounds at {win_w}x{win_h}@{scale}");
                assert!(
                    r.x + r.w <= left_x + inner_w,
                    "radio {i} overflows inner_w into scrollbar at {win_w}x{win_h}@{scale}"
                );
                for (j, &other) in g.radios.iter().enumerate() {
                    if i != j {
                        assert!(!rects_overlap(r, other), "radios {i} and {j} overlap");
                    }
                }
            }
        }

        // Verify scrolling to and clicking the Custom radio button at 320x480 @ 2.0x selects Custom.
        let mut prefs = Prefs::default();
        let mut panel = SettingsPanel::new(&prefs);
        let g = compute_geom(320, 480, 2.0, &prefs, &panel.speed_errors, panel.custom_error);
        let custom_r = g.radios[4];
        let max_s = g.total_content_h.saturating_sub(g.content_area.h) as f32;
        assert!(max_s > 0.0);
        // Scroll down until Custom radio is inside content_area.
        for _ in 0..40 {
            let cur_y = g.content_area.y as f64 + custom_r.y as f64 - panel.scroll_px.round() as f64;
            if cur_y + (custom_r.h as f64 * 0.5) < (g.content_area.y + g.content_area.h) as f64 {
                break;
            }
            assert!(panel.on_wheel(-1.0, 320, 480, 2.0, &prefs));
        }
        let cx = (g.content_area.x + custom_r.x + custom_r.w / 2) as f64;
        let cy = g.content_area.y as f64 + custom_r.y as f64 - panel.scroll_px.round() as f64 + (custom_r.h as f64 * 0.5);
        assert!(g.content_area.contains(cx, cy));
        let ev = panel.on_mouse_down(MouseButton::Left, cx, cy, 320, 480, 2.0, &mut prefs, None);
        assert!(matches!(ev, SettingsEvent::Changed));
        assert_eq!(prefs.search_engine, SearchEngine::Custom);

        let mut buf = vec![0u32; 320 * 480];
        panel.draw(&mut buf, 320, 480, 2.0, &prefs, None);
    }
}
