use super::archive::Kind;
use super::edit::EditAction;
use super::field::{Field, FieldKey};
use super::a11y::put;
use super::jobs::Ask;
use super::menu::Cmd;
use super::widgets::Paint;
use super::{centered, App, Effect, Hit};
use crate::a11y::{Role, Tree};
use crate::i18n::S;
use crate::input::{Key, Mods, MouseButton};
use crate::provider::{Conflict, OpId};
use crate::render::Rect;
use std::collections::VecDeque;
use std::time::Instant;
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::theme::Theme;

mod tiles;
pub(super) use tiles::{Tile, Tiles};

#[derive(Default)]
pub(super) struct Dialogs {
    pub(super) confirm: Option<super::confirm::Confirm>,
    pub(super) picker: Option<super::picker::Picker>,
    pub(super) asks: VecDeque<Ask>,
    pub(super) conflict_batches: VecDeque<(OpId, Vec<Conflict>)>,
    pub(super) suspended_conflicts: Option<Form>,
    pub(super) form: Option<Form>,
    pub(super) all: bool,
    pub(super) sel: usize,
}

impl Dialogs {
    pub(super) fn modal(&self) -> bool {
        !self.asks.is_empty() || self.form.is_some()
    }
}

const FORM_ID: u64 = 12;
const WIDTH: f32 = 600.0;
const HEAD: f32 = 56.0;
const ROW: f32 = 34.0;
const VALUE_ROW: f32 = 24.0;
const LABEL_W: f32 = 170.0;
const BUTTON_W: f32 = 112.0;
const BUTTON_H: f32 = 32.0;
const NOTE_H: f32 = 34.0;
const SECTION_GAP: f32 = 10.0;
const BUTTON_GAP: f32 = 16.0;
const FLAGS_PER_LINE: usize = 4;

fn form_scale(w: f32, h: f32, scale: f32) -> f32 {
    scale.min((w / 360.0).max(0.1)).min((h / 320.0).max(0.1))
}

fn field_rect(row: Rect, s: impl Fn(f32) -> f32) -> Rect {
    let x = row.x + s(LABEL_W).min(row.w * 0.42);
    Rect::new(x, row.y + s(3.0), row.right() - x, row.h - s(6.0))
}

fn info_rect(row: Rect, scale: f32) -> Rect {
    let s = |v: f32| (v * scale).round();
    let side = s(24.0);
    Rect::new(field_rect(row, s).x - s(4.0) - side, row.y + ((row.h - side) / 2.0).round(), side, side)
}

pub(super) enum Control {
    Text { label: String, field: Field, placeholder: &'static str, info: Option<(S, S)> },
    Choice { label: String, options: Vec<String>, sel: usize },
    Picker { label: String, tile: Tile },
    Tiles(Box<Tiles>),
    Check { label: String, on: bool },
    Flags { label: String, items: Vec<(String, bool)>, cur: usize, spots: Vec<Rect> },
    Value { label: String, value: String },
    Line(String),
    Paragraph { text: String, lines: Vec<String> },
}

impl Control {
    pub fn text(label: &str, value: &str, placeholder: &'static str) -> Self {
        let mut field = Field::default();
        field.edit.set(value);
        Control::Text { label: label.to_owned(), field, placeholder, info: None }
    }

    pub fn with_info(mut self, title: S, details: S) -> Self {
        if let Control::Text { info, .. } = &mut self {
            *info = Some((title, details));
        }
        self
    }

    pub(super) fn info(&self) -> Option<(S, S)> {
        match self {
            Control::Text { info, .. } => *info,
            _ => None,
        }
    }

    pub fn secret(label: &str, placeholder: &'static str) -> Self {
        let mut c = Self::text(label, "", placeholder);
        if let Control::Text { field, .. } = &mut c {
            field.secret = true;
        }
        c
    }

    pub fn choice(label: &str, options: Vec<String>, sel: usize) -> Self {
        let sel = sel.min(options.len().saturating_sub(1));
        Control::Choice { label: label.to_owned(), options, sel }
    }

    pub fn check(label: &str, on: bool) -> Self {
        Control::Check { label: label.to_owned(), on }
    }

    pub fn flags(label: &str, items: Vec<(String, bool)>) -> Self {
        Control::Flags { label: label.to_owned(), items, cur: 0, spots: Vec::new() }
    }

    pub fn value(label: &str, value: &str) -> Self {
        Control::Value { label: label.to_owned(), value: value.to_owned() }
    }

    pub fn line(text: &str) -> Self {
        Control::Line(text.to_owned())
    }

    pub fn paragraph(text: String) -> Self {
        Control::Paragraph { text, lines: Vec::new() }
    }

    fn height(&self, flag_columns: usize, scale: f32) -> f32 {
        match self {
            Control::Value { .. } | Control::Line(_) => VALUE_ROW,
            Control::Paragraph { lines, .. } => VALUE_ROW * lines.len().max(1) as f32,
            Control::Flags { items, .. } => ROW * flag_grid(items.len(), flag_columns).0 as f32,
            Control::Tiles(t) => t.height / scale,
            _ => ROW,
        }
    }
}

fn section_gaps(controls: &[Control]) -> Vec<bool> {
    let line = |c: &Control| matches!(c, Control::Line(_) | Control::Paragraph { .. });
    controls.iter().enumerate().map(|(k, c)| k > 0 && line(c) != line(&controls[k - 1])).collect()
}

fn flag_columns(kind: &Kind, width: f32, scale: f32) -> usize {
    if matches!(kind, Kind::UserMenu { .. }) {
        let row = (width / scale - 54.0).max(0.0);
        ((row - LABEL_W.min(row * 0.42)) / 144.0).floor().clamp(1.0, FLAGS_PER_LINE as f32) as usize
    } else {
        FLAGS_PER_LINE
    }
}

fn flag_grid(n: usize, columns: usize) -> (usize, usize) {
    let lines = n.div_ceil(columns).max(1);
    (lines, n.div_ceil(lines).max(1))
}

pub(super) struct Form {
    pub kind: Kind,
    pub title: String,
    pub controls: Vec<Control>,
    pub buttons: Vec<&'static str>,
    pub focus: usize,
    pub note: String,
    pub error: bool,
    pub progress: Option<f32>,
    pub rows: Vec<Rect>,
    pub button_rects: Vec<Rect>,
    pub(super) rect: Rect,
    pub(super) close_rect: Rect,
    pub document: super::update_dialog::Document,
}

impl Form {
    fn visible_row(&self, row: Rect) -> Rect {
        if matches!(self.kind, Kind::Update(_)) {
            return row;
        }
        let v = self.document.viewport;
        let y = row.y - self.document.scroll.pos;
        let top = y.max(v.y);
        Rect::new(row.x, top, row.w, ((y + row.h).min(v.bottom()) - top).max(0.0))
    }

    fn choice_rect(&self, k: usize) -> Rect {
        self.rows.get(k).map_or_else(Rect::default, |&row| self.visible_row(field_rect(row, |v| (v * self.document.scale).round())))
    }

    pub(super) fn info_anchor(&self, k: usize) -> Option<Rect> {
        self.controls.get(k)?.info()?;
        Some(self.visible_row(info_rect(*self.rows.get(k)?, self.document.scale)))
    }

    pub fn new(kind: Kind, title: &str, controls: Vec<Control>, buttons: Vec<&'static str>) -> Self {
        let focus = controls.iter().position(|c| !matches!(c, Control::Value { .. } | Control::Line(_) | Control::Paragraph { .. })).unwrap_or(controls.len());
        Self { kind, title: title.to_owned(), controls, buttons, focus, note: String::new(), error: false, progress: None, rect: Rect::default(), close_rect: Rect::default(), rows: Vec::new(), button_rects: Vec::new(), document: Default::default() }
    }

    pub fn text(&self, k: usize) -> &str {
        match self.controls.get(k) {
            Some(Control::Text { field, .. }) => field.text(),
            _ => "",
        }
    }

    pub fn wipe_secrets(&mut self) {
        for c in &mut self.controls {
            if let Control::Text { field, .. } = c {
                if field.secret {
                    field.edit.wipe();
                }
            }
        }
    }

    pub fn set_text(&mut self, k: usize, value: &str) {
        if let Some(Control::Text { field, .. }) = self.controls.get_mut(k) {
            field.edit.set(value);
        }
    }

    pub fn choice(&self, k: usize) -> usize {
        match self.controls.get(k) {
            Some(Control::Choice { sel, .. }) => *sel,
            _ => 0,
        }
    }

    pub fn picked(&self, k: usize) -> &str {
        match self.controls.get(k) {
            Some(Control::Picker { tile, .. }) => &tile.value,
            _ => "",
        }
    }

    pub fn tiles(&self, k: usize) -> Option<&Tiles> {
        match self.controls.get(k) {
            Some(Control::Tiles(t)) => Some(t),
            _ => None,
        }
    }

    pub fn checked(&self, k: usize) -> bool {
        matches!(self.controls.get(k), Some(Control::Check { on: true, .. }))
    }

    pub fn flags(&self, k: usize) -> Vec<bool> {
        match self.controls.get(k) {
            Some(Control::Flags { items, .. }) => items.iter().map(|(_, on)| *on).collect(),
            _ => Vec::new(),
        }
    }

    pub fn say(&mut self, note: impl Into<String>, error: bool) {
        self.note = note.into();
        self.error = error;
    }

    fn properties_buttons(&mut self) -> bool {
        if !matches!(self.kind, Kind::Properties(_)) {
            return false;
        }
        let want = if App::properties_edited(self) { vec![crate::i18n::S::ArchiveOk.t(), crate::i18n::S::WidgetsCancel.t()] } else { vec![crate::i18n::S::ArchiveClose.t()] };
        if self.buttons == want {
            return false;
        }
        self.buttons = want;
        self.focus = self.focus.min(self.slots().saturating_sub(1));
        true
    }

    fn slots(&self) -> usize {
        self.controls.len() + self.buttons.len() + usize::from(matches!(self.kind, Kind::Properties(_)) && self.buttons.len() > 1)
    }

    fn step(&mut self, back: bool) {
        let n = self.slots();
        for _ in 0..n {
            self.focus = if back { (self.focus + n - 1) % n } else { (self.focus + 1) % n };
            if !matches!(self.controls.get(self.focus), Some(Control::Line(_) | Control::Paragraph { .. })) {
                break;
            }
        }
    }
}

impl App {
    fn reveal_form_focus(&mut self) {
        let Some(f) = &mut self.dialogs.form else { return };
        if matches!(f.kind, Kind::Update(_)) {
            return;
        }
        let Some(row) = f.rows.get(f.focus) else { return };
        let v = f.document.viewport;
        let top = row.y - v.y;
        let next = if top < f.document.scroll.target { top } else { f.document.scroll.target.max(top + row.h - v.h) };
        f.document.scroll.snap(next.clamp(0.0, f.document.max()));
    }

    pub(super) fn open_form(&mut self, form: Form) {
        self.close_dropdown();
        self.nav.palette = None;
        if self.dialogs.form.as_ref().is_some_and(|f| matches!(f.kind, Kind::ConflictTable { .. })) {
            self.dialogs.suspended_conflicts = self.dialogs.form.take();
        }
        self.dialogs.form = Some(form);
        self.layout();
        self.dirty = true;
    }

    pub(super) fn form_button(&mut self, b: usize) {
        let b = self.dialogs.form.as_ref().map_or(b, |f| b.min(f.buttons.len().saturating_sub(1)));
        self.form_submit(b);
        self.layout();
        self.dirty = true;
    }

    fn copy_value(&mut self, k: usize) {
        let Some(f) = &mut self.dialogs.form else { return };
        if let Some(Control::Value { label, value }) = f.controls.get(k) {
            let text = value.clone();
            let feedback = crate::tr!(crate::i18n::S::FormCopied, label = label);
            if matches!(f.kind, Kind::Update(_)) {
                f.document.copied = Some((feedback, std::time::Instant::now()));
            } else {
                f.say(feedback, false);
            }
            self.effects.push(Effect::SetClipboard(text));
        }
        self.layout();
    }

    fn form_activate(&mut self, k: usize) {
        let Some(f) = &mut self.dialogs.form else { return };
        let n = f.controls.len();
        if k >= n {
            return self.form_button(k - n);
        }
        match &mut f.controls[k] {
            Control::Choice { .. } => return self.open_form_choice(k),
            Control::Picker { .. } => return self.open_icon_picker(k),
            Control::Tiles(tiles) if tiles.current().is_some() => return self.form_button(0),
            Control::Check { on, .. } => *on = !*on,
            Control::Flags { items, cur, .. } => {
                if let Some(item) = items.get_mut(*cur) {
                    item.1 = !item.1;
                }
            }
            Control::Value { .. } => return self.copy_value(k),
            _ => return,
        }
        self.form_changed(k);
    }

    fn open_form_choice(&mut self, k: usize) {
        let Some(f) = &self.dialogs.form else { return };
        let Some(Control::Choice { options, sel, .. }) = f.controls.get(k) else { return };
        let entries = options.iter().enumerate().map(|(i, label)| (label.clone(), Cmd::FormChoice(k, i), *sel == i)).collect();
        self.dropdown_menu(Hit::Form(k), f.choice_rect(k), entries);
    }

    pub(super) fn choose_form_option(&mut self, k: usize, value: usize) {
        let Some(Control::Choice { options, sel, .. }) = self.dialogs.form.as_mut().and_then(|f| f.controls.get_mut(k)) else { return };
        if value < options.len() && *sel != value {
            *sel = value;
            self.form_changed(k);
            self.dirty = true;
        }
    }

    pub(super) fn sync_form_buttons(&mut self) {
        if self.dialogs.form.as_mut().is_some_and(Form::properties_buttons) {
            self.layout_form();
        }
    }

    pub(super) fn form_key(&mut self, key: Key, m: Mods) -> bool {
        self.sync_form_buttons();
        if !m.ctrl && !m.alt {
            if let Some(Control::Tiles(t)) = self.dialogs.form.as_mut().and_then(|f| f.controls.get_mut(f.focus)) {
                if t.navigate(key) {
                    self.dirty = true;
                    return true;
                }
            }
        }
        if self.map_key(key, m.shift) || self.update_scroll_key(key, m) {
            return true;
        }
        let Some(f) = &mut self.dialogs.form else { return false };
        let k = f.focus;
        let n = f.controls.len();
        let plain = !m.ctrl && !m.alt;
        let choice = matches!(f.controls.get(k), Some(Control::Choice { .. }));
        match key {
            Key::Escape => {
                let last = f.buttons.len().saturating_sub(1);
                self.form_button(last);
            }
            Key::Enter | Key::Space | Key::F(4) if plain && choice => self.open_form_choice(k),
            Key::Enter if matches!(f.controls.get(k), Some(Control::Picker { .. } | Control::Tiles(_))) => self.form_activate(k),
            Key::Down if m.alt && !m.ctrl && choice => self.open_form_choice(k),
            Key::Enter => self.form_button(k.saturating_sub(n)),
            Key::Tab => f.step(m.shift),
            Key::Up if plain => f.step(true),
            Key::Down if plain => f.step(false),
            Key::Left | Key::Right if k >= n => {
                let b = f.buttons.len();
                let at = (k - n).min(b.saturating_sub(1));
                f.focus = n + if key == Key::Left { (at + b - 1) % b } else { (at + 1) % b };
            }
            Key::Left | Key::Right if matches!(f.controls.get(k), Some(Control::Flags { .. })) => {
                if let Some(Control::Flags { items, cur, .. }) = f.controls.get_mut(k).filter(|c| matches!(c, Control::Flags { items, .. } if !items.is_empty())) {
                    let n = items.len();
                    *cur = if key == Key::Left { (*cur + n - 1) % n } else { (*cur + 1) % n };
                }
            }
            Key::Space if !matches!(f.controls.get(k), Some(Control::Text { .. })) => self.form_activate(k),
            Key::Char('C') if m.ctrl && matches!(f.controls.get(k), Some(Control::Value { .. })) => self.copy_value(k),
            _ => {
                let Some(Control::Text { field, .. }) = f.controls.get_mut(k) else { return true };
                let secret = field.secret;
                if let FieldKey::Edited { changed, action } = field.key(key, m) {
                    match action {
                        EditAction::Copy(s) if !secret => self.effects.push(Effect::SetClipboard(s)),
                        EditAction::Paste => self.effects.push(Effect::Paste),
                        _ => {}
                    }
                    if changed {
                        self.form_changed(k);
                    }
                }
            }
        }
        self.reveal_form_focus();
        self.dirty = true;
        true
    }

    pub(super) fn form_insert(&mut self, s: &str) -> bool {
        let Some(f) = &mut self.dialogs.form else { return false };
        if !self.dialogs.asks.is_empty() {
            return true;
        }
        if f.tiles(f.focus).is_some() {
            if s == " " {
                return true;
            }
            if let Some(search) = f.controls[..f.focus].iter().rposition(|c| matches!(c, Control::Text { .. })) {
                f.focus = search;
            }
        }
        let k = f.focus;
        self.form_insert_at(k, s.lines().next().unwrap_or(""));
        true
    }

    pub(super) fn form_insert_at(&mut self, k: usize, s: &str) {
        if let Some(field) = self.form_text_mut(k) {
            field.insert(s);
            self.form_changed(k);
            self.dirty = true;
        }
    }

    pub(super) fn form_text(&self, k: usize) -> Option<&Field> {
        match self.dialogs.form.as_ref()?.controls.get(k)? {
            Control::Text { field, .. } => Some(field),
            _ => None,
        }
    }

    pub(super) fn form_text_mut(&mut self, k: usize) -> Option<&mut Field> {
        match self.dialogs.form.as_mut()?.controls.get_mut(k)? {
            Control::Text { field, .. } => Some(field),
            _ => None,
        }
    }

    pub(super) fn form_text_focus(&self) -> Option<usize> {
        let k = self.dialogs.form.as_ref().filter(|_| self.dialogs.asks.is_empty())?.focus;
        self.form_text(k).map(|_| k)
    }

    pub(super) fn form_text_rect(&self, k: usize) -> Option<Rect> {
        let f = self.dialogs.form.as_ref()?;
        f.rows.get(k).map(|r| f.visible_row(*r))
    }

    pub(super) fn form_down(&mut self, x: f32, y: f32, button: MouseButton, clicks: u8, now: Instant) -> bool {
        if self.dialogs.form.is_none() || !self.dialogs.asks.is_empty() {
            return false;
        }
        self.sync_form_buttons();
        if let Some(f) = &self.dialogs.form {
            if matches!(f.kind, Kind::Properties(_)) && !f.rect.contains(x, y) && !self.in_title(y) {
                if button == MouseButton::Left && !App::properties_edited(f) {
                    self.form_button(f.buttons.len().saturating_sub(1));
                }
                return true;
            }
        }
        if self.update_scroll_down(x, y) {
            return true;
        }
        let k = match self.form_hit(x, y) {
            Some(Hit::FormTile(k, i)) => {
                if button == MouseButton::Left {
                    self.form_tile(k, i, clicks >= 2);
                }
                return true;
            }
            Some(Hit::FormInfo(k)) => {
                if button == MouseButton::Left {
                    self.toggle_form_info(k, now);
                }
                return true;
            }
            Some(Hit::Form(k)) => k,
            _ => return false,
        };
        self.dirty = true;
        if self.form_text(k).is_some() {
            if let Some(f) = &mut self.dialogs.form {
                f.focus = k;
            }
            if button == MouseButton::Right {
                self.text_field_menu(x, y);
                return true;
            }
            let (clicks, shift) = (self.text_clicks((x, y), clicks, now), self.mods.shift);
            if let Some(field) = self.form_text_mut(k) {
                field.click(x, clicks, shift);
            }
            self.pressed = Hit::Form(k);
            return true;
        }
        let Some(f) = &mut self.dialogs.form else { return false };
        f.focus = k;
        let n = f.controls.len();
        self.pressed = Hit::Form(k);
        if k >= n {
            return true;
        }
        match &mut f.controls[k] {
            Control::Choice { .. } | Control::Picker { .. } | Control::Tiles(_) => {}
            Control::Flags { spots, cur, .. } => {
                if let Some(i) = spots.iter().position(|s| s.contains(x, y)) {
                    *cur = i;
                    self.form_activate(k);
                }
            }
            _ => self.form_activate(k),
        }
        true
    }

    pub(super) fn form_up(&mut self, h: Hit) -> bool {
        let (Hit::Form(k), Some(f)) = (h, &self.dialogs.form) else { return false };
        if k >= f.controls.len() || matches!(f.controls.get(k), Some(Control::Choice { .. } | Control::Picker { .. })) {
            self.form_activate(k);
        }
        true
    }

    pub(super) fn form_a11y(&self, t: &mut Tree, targets: &mut Vec<(u64, Hit)>) -> Option<usize> {
        let f = self.dialogs.form.as_ref().filter(|_| self.dialogs.asks.is_empty())?;
        let d = t.add(0, FORM_ID, Role::Dialog, &f.title, f.rect);
        t.nodes[d].help = f.note.clone();
        let mut focus = d;
        if let Kind::SpaceMap(map) = &f.kind {
            focus = map.a11y(t, targets, d, self.style.decimal).unwrap_or(d);
        }
        for (k, (c, &r)) in f.controls.iter().zip(&f.rows).enumerate() {
            let r = if matches!(c, Control::Choice { .. } | Control::Picker { .. }) { f.choice_rect(k) } else { f.visible_row(r) };
            let (role, label, value) = match c {
                Control::Text { label, field, .. } => (Role::Edit, label, if field.secret { String::new() } else { field.text().to_owned() }),
                Control::Choice { label, options, sel } => (Role::ComboBox, label, options.get(*sel).cloned().unwrap_or_default()),
                Control::Picker { label, tile } => (Role::Button, label, tile.name.clone()),
                Control::Tiles(tiles) => (Role::List, &tiles.label, tiles.current().map_or_else(String::new, |t| t.name.clone())),
                Control::Check { label, .. } => (Role::CheckBox, label, String::new()),
                Control::Flags { label, items, .. } => (Role::Group, label, items.iter().filter(|i| i.1).map(|i| i.0.as_str()).collect::<Vec<_>>().join(", ")),
                Control::Value { label, value } => (Role::Text, label, value.clone()),
                Control::Line(text) | Control::Paragraph { text, .. } => (Role::Text, text, String::new()),
            };
            let node = put(t, targets, d, Hit::Form(k), role, label, r);
            t.nodes[node].value = value;
            t.nodes[node].selected = matches!(c, Control::Check { on: true, .. });
            if let Some((title, details)) = c.info() {
                let button = put(t, targets, d, Hit::FormInfo(k), Role::Button, title.t(), f.info_anchor(k).unwrap_or_default());
                t.nodes[button].help = details.t().to_owned();
                t.nodes[node].help = details.t().to_owned();
            }
            if f.focus == k {
                focus = node;
            }
            if let Control::Tiles(tiles) = c {
                for (i, tile) in tiles.tiles.iter().enumerate() {
                    let item = put(t, targets, node, Hit::FormTile(k, i), Role::ListItem, &tile.name, tiles.bounds(r, i));
                    t.nodes[item].selected = i == tiles.selected;
                    if f.focus == k && i == tiles.selected {
                        focus = item;
                    }
                }
            }
            if let Control::Flags { items, cur, spots, .. } = c {
                for (j, (name, on)) in items.iter().enumerate() {
                    let option = put(t, targets, node, Hit::FormFlag(k, j), Role::CheckBox, name, spots.get(j).copied().unwrap_or_default());
                    t.nodes[option].selected = *on;
                    if f.focus == k && *cur == j {
                        focus = option;
                    }
                }
            }
        }
        let n = f.controls.len();
        for (b, (label, &r)) in f.buttons.iter().zip(&f.button_rects).enumerate() {
            let node = put(t, targets, d, Hit::Form(n + b), Role::Button, label, r);
            if let Kind::SpaceMap(map) = &f.kind {
                t.nodes[node].enabled = map.enabled(b);
            }
            if f.focus == n + b {
                focus = node;
            }
        }
        if matches!(f.kind, Kind::Properties(_)) && f.buttons.len() > 1 {
            let k = n + f.buttons.len();
            let node = put(t, targets, d, Hit::Form(k), Role::Button, crate::i18n::S::ArchiveClose.t(), f.close_rect);
            if f.focus == k {
                focus = node;
            }
        }
        Some(focus)
    }

    pub(super) fn form_a11y_focus(&mut self, k: usize) {
        if let Some(f) = &mut self.dialogs.form {
            f.focus = k.min(f.slots().saturating_sub(1));
        }
        self.reveal_form_focus();
    }

    pub(super) fn form_tile(&mut self, k: usize, i: usize, apply: bool) {
        let Some(f) = &mut self.dialogs.form else { return };
        if let Kind::SpaceMap(map) = &mut f.kind {
            let activate = map.select(i);
            f.focus = map.slot();
            if apply && activate {
                self.form_submit(super::space_map::TREE);
            }
            self.layout();
            self.dirty = true;
            return;
        }
        let Some(Control::Tiles(tiles)) = f.controls.get_mut(k) else { return };
        if i >= tiles.tiles.len() {
            return;
        }
        f.focus = k;
        tiles.select(i);
        self.dirty = true;
        if apply {
            self.form_button(0);
        }
    }

    pub(super) fn form_tiles_wheel(&mut self, delta: f32) -> bool {
        let k = match self.hover {
            Hit::FormTile(k, _) | Hit::Form(k) => k,
            _ => return false,
        };
        let Some(f) = &mut self.dialogs.form else { return false };
        if let Kind::SpaceMap(map) = &mut f.kind {
            map.scroll(delta);
            self.layout();
            self.dirty = true;
            return true;
        }
        let Some(Control::Tiles(tiles)) = f.controls.get_mut(k) else { return false };
        tiles.scroll_by(-delta * 48.0 * f.document.scale);
        let (x, y) = f.document.pointer;
        self.hover = self.hit(x, y);
        self.dirty = true;
        true
    }

    pub(super) fn form_a11y_flag(&mut self, k: usize, j: usize, toggle: bool) {
        self.form_a11y_focus(k);
        if let Some(Control::Flags { items, cur, .. }) = self.dialogs.form.as_mut().and_then(|f| f.controls.get_mut(k)) {
            if j >= items.len() {
                return;
            }
            *cur = j;
            if toggle {
                self.form_activate(k);
            }
        }
        self.dirty = true;
    }

    pub(super) fn form_a11y_invoke(&mut self, k: usize) {
        self.sync_form_buttons();
        self.form_a11y_focus(k);
        match self.dialogs.form.as_ref().and_then(|f| f.controls.get(k)) {
            Some(Control::Text { .. }) => {}
            _ => self.form_activate(k),
        }
        self.dirty = true;
    }

    pub(super) fn form_hit(&self, x: f32, y: f32) -> Option<Hit> {
        let f = self.dialogs.form.as_ref()?;
        if matches!(f.kind, Kind::Properties(_)) && f.close_rect.contains(x, y) {
            return Some(Hit::Form(f.controls.len() + if f.buttons.len() > 1 { f.buttons.len() } else { 0 }));
        }
        if let Kind::SpaceMap(map) = &f.kind {
            if let Some(hit) = map.hit(x, y) {
                return Some(hit);
            }
        }
        if let Some(b) = f.button_rects.iter().position(|r| r.contains(x, y)) {
            return Some(Hit::Form(f.controls.len() + b));
        }
        if let Some(k) = f.rows.iter().take(if matches!(f.kind, Kind::Update(_)) { 2 } else { f.rows.len() }).position(|r| {
            let r = f.visible_row(*r);
            r.h > 0.0 && r.contains(x, y)
        }) {
            if let Some(tiles) = f.tiles(k) {
                return Some(tiles.hit(f.visible_row(f.rows[k]), x, y).map_or(Hit::Form(k), |i| Hit::FormTile(k, i)));
            }
            if f.info_anchor(k).is_some_and(|r| r.h > 0.0 && r.contains(x, y)) {
                return Some(Hit::FormInfo(k));
            }
            if matches!(f.controls.get(k), Some(Control::Choice { .. } | Control::Picker { .. })) && !f.choice_rect(k).contains(x, y) {
                return Some(Hit::Dialog);
            }
            return Some(Hit::Form(k));
        }
        if self.in_title(y) {
            return Some(self.caption_hit(x, y));
        }
        Some(if f.rect.contains(x, y) { Hit::Dialog } else { Hit::Modal })
    }

    pub(super) fn layout_form(&mut self) {
        let (w, h) = self.size;
        let sc = form_scale(w, h, self.scale);
        let s = |v: f32| (v * sc).round();
        let Some(f) = &mut self.dialogs.form else { return };
        f.properties_buttons();
        if f.layout_map(w, h, sc) {
            return;
        }
        if matches!(f.kind, Kind::Update(_)) {
            f.layout_update(w, h, sc);
            return;
        }
        let fw = s(WIDTH).min((w - s(24.0)).max(1.0));
        let columns = flag_columns(&f.kind, fw, sc);
        let gaps = section_gaps(&f.controls);
        let gaps_height = gaps.iter().filter(|&&g| g).count() as f32 * s(SECTION_GAP);
        let note = if f.note.is_empty() && f.progress.is_none() && !matches!(f.kind, Kind::Properties(_)) { s(8.0) } else { s(NOTE_H) };
        let footer = if matches!(f.kind, Kind::Properties(_)) && f.buttons.len() == 1 { s(12.0) } else { s(BUTTON_GAP) + s(BUTTON_H) + s(20.0) };
        let fixed = f.controls.iter().filter(|c| !matches!(c, Control::Tiles(_))).map(|c| s(c.height(columns, sc))).sum::<f32>() + gaps_height;
        let mut body = fixed;
        for c in &mut f.controls {
            if let Control::Tiles(t) = c {
                t.layout(fw - s(40.0), h - s(24.0) - s(HEAD) - note - footer - fixed, sc);
                body += t.height;
            }
        }
        let fh = (s(HEAD) + body + note + footer).min((h - s(24.0)).max(1.0));
        let x = ((w - fw) / 2.0).round();
        let y = ((h - fh) / 2.0).round();
        f.rect = Rect::new(x, y, fw, fh);
        f.document.scale = sc;
        f.document.height = body;
        f.document.viewport = Rect::new(x + s(20.0), y + s(HEAD), (fw - s(40.0)).max(0.0), (fh - s(HEAD) - note - footer).max(0.0));
        f.document.scroll.clamp(f.document.max());
        f.close_rect = if matches!(f.kind, Kind::Properties(_)) { Rect::new(f.rect.right() - s(44.0), y + s(12.0), s(32.0), s(32.0)) } else { Rect::default() };
        let mut ry = y + s(HEAD);
        f.rows = f
            .controls
            .iter()
            .zip(&gaps)
            .map(|(c, &gap)| {
                if gap {
                    ry += s(SECTION_GAP);
                }
                let r = Rect::new(x + s(20.0), ry, (fw - s(40.0) - if f.document.max() > 0.0 { s(14.0) } else { 0.0 }).max(0.0), s(c.height(columns, sc)));
                ry += r.h;
                r
            })
            .collect();
        let n = f.buttons.len();
        let gap = s(8.0);
        let room = (fw - s(40.0) - gap * (n as f32 - 1.0)) / n.max(1) as f32;
        let top = f.rect.bottom() - s(20.0) - s(BUTTON_H);
        let mut right = f.rect.right() - s(20.0);
        let mut rects: Vec<Rect> = f
            .buttons
            .iter()
            .rev()
            .map(|b| {
                let bw = s(b.chars().map(|c| if c >= '\u{2E80}' { 13.0 } else { 7.5 }).sum::<f32>() + 32.0).max(s(BUTTON_W)).min(room);
                right -= bw;
                let r = Rect::new(right, top, bw, s(BUTTON_H));
                right -= gap;
                r
            })
            .collect();
        rects.reverse();
        f.button_rects = rects;
        if matches!(f.kind, Kind::Properties(_)) && f.buttons.len() == 1 {
            f.button_rects[0] = f.close_rect;
        }
    }

    pub(super) fn draw_form<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        if self.draw_update_dialog(g, t) {
            return;
        }
        let sc = form_scale(self.size.0, self.size.1, self.scale);
        if self.draw_map(g, t, sc) {
            return;
        }
        let (font, small, bold) = (FontStyle::new(FontFamily::Ui, 13.0 * sc, false), FontStyle::new(FontFamily::Ui, 12.0 * sc, false), FontStyle::new(FontFamily::Ui, 16.0 * sc, true));
        let icons = FontStyle::new(FontFamily::Icons, 10.0 * sc, false);
        let s = |v: f32| (v * sc).round();
        let mut picker_images = Vec::new();
        let mut grid_images = Vec::new();
        if let Some(f) = &self.dialogs.form {
            for c in &f.controls {
                match c {
                    Control::Picker { tile, .. } => picker_images.extend(tile.image.iter().cloned()),
                    Control::Tiles(t) => grid_images.extend(t.tiles.iter().filter_map(|tile| tile.image.clone())),
                    _ => {}
                }
            }
        }
        self.request_menu_images(&picker_images, super::context::image_px(sc), |key| g.has_image(key));
        self.request_menu_images(&grid_images, s(tiles::ICON_SIZE) as u32, |key| g.has_image(key));
        let (s4, s8, s20) = (s(4.0), s(8.0), s(20.0));
        let (hover, active, pressed) = (self.hover, self.active, self.pressed);
        let choice_open = match self.menu_owner {
            Some(super::MenuOwner::Button(Hit::Form(k))) => self.menu_open_from(Hit::Form(k)).then_some(k),
            _ => None,
        };
        let mut reflow = false;
        if let Some(f) = self.dialogs.form.as_mut().filter(|f| !matches!(f.kind, Kind::ConflictTable { .. })) {
            reflow = f.properties_buttons();
            let width = (f.rect.w - s(62.0)).max(1.0);
            for c in &mut f.controls {
                if let Control::Paragraph { text, lines } = c {
                    let next = super::update_dialog::wrapped(g, text, small, width);
                    if *lines != next {
                        *lines = next;
                        reflow = true;
                    }
                }
            }
        }
        if reflow {
            self.layout_form();
        }
        let Some(f) = &mut self.dialogs.form else { return };
        let d = f.rect;
        g.dl.round_rect(d, t.bg, s8);
        g.dl.outline(d, t.popup_border, s8, 1.0);
        let mb = g.metrics(bold);
        let properties = matches!(f.kind, Kind::Properties(_));
        g.text(d.x + s20, (d.y + s20 + mb.ascent).round(), &f.title, bold, t.text, d.w - if properties { s(72.0) } else { 2.0 * s20 });
        let mf = g.metrics(font);
        let mid = |r: Rect| (r.y + (r.h + mf.ascent - mf.descent) / 2.0).round();
        let n = f.controls.len();
        g.dl.set_clip(Some(f.document.viewport));
        let top = f.document.viewport.y + f.document.scroll.pos;
        let bottom = f.document.viewport.bottom() + f.document.scroll.pos;
        let first = f.rows.partition_point(|r| r.bottom() <= top);
        let last = f.rows.partition_point(|r| r.y < bottom);
        for k in first..last {
            let mut row = f.rows[k];
            row.y -= f.document.scroll.pos;
            let focused = f.focus == k;
            let area = field_rect(row, s);
            let lx = area.x;
            let label_w = lx - row.x;
            match &mut f.controls[k] {
                Control::Text { label, field, placeholder, info } => {
                    let label_room = if info.is_some() {
                        let r = info_rect(row, sc);
                        let hot = hover == Hit::FormInfo(k);
                        if hot {
                            g.dl.round_rect(r, t.button_hover, s4);
                        }
                        centered(g, r, "\u{E946}", FontStyle::new(FontFamily::Icons, 15.0 * sc, false), if hot { t.accent } else { t.text_dim });
                        r.x - row.x
                    } else {
                        label_w
                    };
                    g.text(row.x, mid(row), label, font, t.text, label_room - s8);
                    g.dl.round_rect(area, t.input_bg, s4);
                    g.dl.outline(area, if focused { t.accent } else { t.input_border }, s4, if focused { sc.round().max(1.0) } else { 1.0 });
                    let inner = Rect::new(area.x + s8, area.y, area.w - 2.0 * s8, area.h);
                    field.draw(g, t, inner, font, focused && active, placeholder, sc, Some(&self.preedit));
                }
                Control::Choice { label, options, sel } => {
                    g.text(row.x, mid(row), label, font, t.text, label_w - s8);
                    let text = options.get(*sel).map_or("", String::as_str);
                    let open = choice_open == Some(k);
                    Paint::new(g, t, sc).picker(area, text, font, if open { -90.0 } else { 90.0 }, open, hover == Hit::Form(k));
                    if focused {
                        g.dl.outline(area, t.accent, s4, sc.round().max(1.0));
                    }
                }
                Control::Picker { label, tile } => {
                    g.text(row.x, mid(row), label, font, t.text, label_w - s8);
                    g.dl.round_rect(area, if hover == Hit::Form(k) { t.button_hover } else { t.input_bg }, s4);
                    g.dl.outline(area, if focused { t.accent } else { t.input_border }, s4, if focused { sc.max(1.0) } else { 1.0 });
                    let size = super::context::image_px(sc);
                    let side = size as f32;
                    let icon = Rect::new(area.x + s8, (area.y + (area.h - side) / 2.0).round(), side, side);
                    tile.draw_icon(&mut Paint::new(g, t, sc), icon, size);
                    let tx = icon.right() + s8;
                    g.text(tx, mid(area), &tile.name, font, t.text, (area.right() - s(24.0) - tx).max(0.0));
                    centered(g, Rect::new(area.right() - s(24.0), area.y, s(24.0), area.h), "\u{E76C}", icons, t.text_dim);
                }
                Control::Tiles(tiles) => {
                    let hot = match hover {
                        Hit::FormTile(at, i) if at == k => Some(i),
                        _ => None,
                    };
                    tiles.draw(&mut Paint::new(g, t, sc), row, focused, hot);
                    g.dl.set_clip(Some(f.document.viewport));
                }
                Control::Check { label, on } => {
                    let bx = Rect::new(lx, row.y + (row.h - s(18.0)) / 2.0, s(18.0), s(18.0));
                    draw_box(g, t, bx, *on, focused || hover == Hit::Form(k), s4, sc);
                    g.text(bx.right() + s8, mid(row), label, font, t.text, row.right() - bx.right() - s8);
                }
                Control::Flags { label, items, cur, spots } => {
                    let line_h = s(ROW);
                    g.text(row.x, mid(Rect::new(row.x, row.y, row.w, line_h)), label, font, t.text, label_w - s8);
                    let cols = flag_grid(items.len(), flag_columns(&f.kind, d.w, sc)).1;
                    let cw = ((row.right() - lx) / cols as f32).floor();
                    spots.clear();
                    for (i, (name, on)) in items.iter().enumerate() {
                        let cell = Rect::new(lx + (i % cols) as f32 * cw, row.y + (i / cols) as f32 * line_h, cw, line_h);
                        let room = (cw - s(27.0)).max(0.0);
                        let tw = g.measure(name, small).min(room);
                        let spot = Rect::new(cell.x, cell.y + s(4.0), s(22.0) + tw + s(6.0), cell.h - s(8.0));
                        let bx = Rect::new(cell.x, cell.y + (cell.h - s(16.0)) / 2.0, s(16.0), s(16.0));
                        draw_box(g, t, bx, *on, focused && i == *cur, s4, sc);
                        g.text(bx.right() + s(5.0), mid(cell), name, small, t.text, room);
                        if focused && i == *cur {
                            g.dl.rect(Rect::new(bx.right() + s(5.0), spot.bottom() - s(2.0), tw, s(1.0).max(1.0)), t.accent);
                        }
                        spots.push(spot);
                    }
                }
                Control::Line(text) => {
                    let ms = g.metrics(small);
                    let base = (row.y + (row.h + ms.ascent - ms.descent) / 2.0).round();
                    g.text(row.x + s8, base, text, small, t.text, row.w - s8);
                }
                Control::Paragraph { lines, .. } => {
                    let ms = g.metrics(small);
                    for (line, text) in lines.iter().enumerate() {
                        let base = (row.y + s(VALUE_ROW) * line as f32 + (s(VALUE_ROW) + ms.ascent - ms.descent) / 2.0).round();
                        g.text(row.x + s8, base, text, small, t.text, row.w - s8);
                    }
                }
                Control::Value { label, value } => {
                    if hover == Hit::Form(k) || focused {
                        g.dl.round_rect(row, if focused { t.selection } else { t.hover }, s4);
                    }
                    let ms = g.metrics(small);
                    let base = (row.y + (row.h + ms.ascent - ms.descent) / 2.0).round();
                    g.text(row.x + s8, base, label, small, t.text_dim, label_w - s(16.0));
                    g.text(lx, base, value, small, t.text, row.right() - lx - s8);
                }
            }
        }
        if f.document.max() > 0.0 {
            g.dl.round_rect(f.document.thumb(), if f.document.grab.is_some() { t.scrollbar_hover } else { t.scrollbar }, s(3.0));
        }
        g.dl.set_clip(None);
        let note_y = f.document.viewport.bottom() + s(6.0);
        if let Some(p) = f.progress {
            let bar = Rect::new(d.x + s20, note_y, d.w - 2.0 * s20, s4);
            g.dl.round_rect(bar, t.separator, s(2.0));
            g.dl.round_rect(Rect::new(bar.x, bar.y, (bar.w * p.clamp(0.0, 1.0)).max(s4), bar.h), t.accent, s(2.0));
        }
        if !f.note.is_empty() {
            let base = (note_y + s(6.0) + mf.ascent).round();
            g.text(d.x + s20, base, &f.note, small, if f.error { t.error } else { t.text_dim }, d.w - 2.0 * s20);
        }
        for (b, (r, label)) in f.button_rects.iter().zip(&f.buttons).enumerate() {
            if properties && f.buttons.len() == 1 {
                continue;
            }
            let primary = f.focus == n + b || (f.focus < n && b == 0);
            let hot = hover == Hit::Form(n + b) || pressed == Hit::Form(n + b);
            if primary {
                g.dl.round_rect(*r, if hot { t.accent.alpha(0xD0) } else { t.accent }, s4);
            } else {
                g.dl.round_rect(*r, if hot { t.button_pressed } else { t.button_hover }, s4);
                g.dl.outline(*r, t.input_border, s4, 1.0);
            }
            let lw = g.measure(label, font);
            g.text((r.x + (r.w - lw) / 2.0).round(), mid(*r), label, font, if primary { t.bg } else { t.text }, r.w);
        }
        if properties {
            let k = n + if f.buttons.len() > 1 { f.buttons.len() } else { 0 };
            if hover == Hit::Form(k) || pressed == Hit::Form(k) || f.focus == k {
                g.dl.round_rect(f.close_rect, t.button_hover, s4);
            }
            if f.focus == k {
                g.dl.outline(f.close_rect, t.accent, s4, sc.max(1.0));
            }
            centered(g, f.close_rect, super::G_CLOSE, icons, t.text);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_box<B: TextBackend>(g: &mut Gfx<B>, t: &Theme, bx: Rect, on: bool, hot: bool, r: f32, sc: f32) {
    if on {
        g.dl.round_rect(bx, t.accent, r);
        g.dl.check(bx, crate::theme::ink_on(t.accent));
    } else {
        g.dl.outline(bx, if hot { t.accent } else { t.text_dim }, r, sc.round().max(1.0));
    }
}
