use super::edit::EditAction;
use super::field::{Field, FieldKey};
use super::{centered, App, Effect, Focus, Hit, Tab, G_CLOSE};
use crate::input::{Key, Mods};
use crate::render::Rect;
use crate::text::{Gfx, TextBackend};
use crate::theme::Theme;

use crate::filter::{token_ranges, ATTRIBUTE_KEYS, KIND_VALUES};
use crate::query_attrs::Clock;
use std::ops::Range;

const MAX_SAVED: usize = 64;
const MAX_FILTER_LEN: usize = 4096;

fn filter_completions(text: &str, caret: usize, tags: &[crate::tags::Tag]) -> (Range<usize>, Vec<String>) {
    let range = token_ranges(text).into_iter().find(|r| r.start <= caret && caret <= r.end).unwrap_or(caret..caret);
    let raw = &text[range.start..caret];
    let (sign, token) = raw.strip_prefix('!').map_or(("", raw), |t| ("!", t));
    let (key, value) = token.split_once(':').unwrap_or((token, ""));
    let prefix = value.trim_start_matches('"').to_lowercase();
    let suggestions = if token.contains(':') {
        let values: &[&str] = match key.to_ascii_lowercase().as_str() {
            "ext" => &["jpg", "png", "pdf", "txt", "zip"],
            "kind" => KIND_VALUES,
            "size" => &[">10M", "<1M", "1M..100M"],
            "modified" | "created" | "accessed" | "dm" | "dc" | "da" => &["today", "yesterday", "week", "month", "year"],
            "hidden" => &["true", "false"],
            _ => &[],
        };
        if key.eq_ignore_ascii_case("tag") {
            tags.iter().filter(|tag| tag.name.to_lowercase().starts_with(&prefix)).map(|tag| format!("{sign}{key}:\"{}\"", tag.name)).take(9).collect()
        } else {
            values.iter().filter(|v| v.starts_with(&prefix)).map(|v| format!("{sign}{key}:{v}")).collect()
        }
    } else {
        let key = key.to_ascii_lowercase();
        let mut matches = ATTRIBUTE_KEYS.iter().filter(|k| key.len() >= 2 && k.starts_with(&key) && (**k != "tag" || !tags.is_empty()));
        match (matches.next(), matches.next()) {
            (Some(k), None) => vec![format!("{sign}{k}:")],
            _ => Vec::new(),
        }
    };
    (range, suggestions)
}

const BOX_W: f32 = 245.0;
const MAX_W: f32 = 480.0;
pub(super) const MIN_W: f32 = 90.0;
const G_FILTER: &str = "\u{E721}";

#[derive(Clone, Copy, Default)]
pub(super) struct FilterRects {
    pub field: Rect,
    pub inner: Rect,
    pub close: Rect,
}

impl FilterRects {
    pub(super) fn place(bar: Rect, room: f32, typing: bool, scale: f32) -> Self {
        let s = |v: f32| (v * scale).round();
        let w = s(BOX_W).min(room).max(0.0);
        let field = Rect::new(bar.x + s(6.0), bar.y + s(3.0), w, (bar.h - s(6.0)).max(0.0));
        let side = (field.h - s(4.0)).max(0.0);
        let close = if typing { Rect::new(field.right() - side - s(2.0), field.y + s(2.0), side, side) } else { Rect::default() };
        let edge = if typing { close.x } else { field.right() };
        let inner = Rect::new(field.x + s(24.0), field.y, (edge - s(4.0) - field.x - s(24.0)).max(0.0), field.h);
        Self { field, inner, close }
    }

    pub(super) fn grow(&mut self, text_w: f32, room: f32, scale: f32) {
        let s = |v: f32| (v * scale).round();
        let missing = (text_w + s(2.0)).ceil() - self.inner.w;
        let extra = missing.min(s(MAX_W).min(room.floor()) - self.field.w);
        if self.close.w > 0.0 && extra > 0.0 {
            self.field.w += extra;
            self.inner.w += extra;
            self.close.x += extra;
        }
    }
}

impl Tab {
    pub(super) fn reset_filter(&mut self) {
        self.filter = None;
        if let Some(v) = self.view.as_mut().filter(|v| v.is_filtered()) {
            v.set_filter("");
        }
    }

    pub(super) fn refilter_view(&mut self, clock: Clock, tags: &[crate::tags::Tag]) {
        if let (Some(v), Some(f)) = (&mut self.view, &self.filter) {
            v.apply_filter(crate::filter::NameFilter::with_context(f.text(), clock, tags));
        }
    }
}

impl App {
    pub(super) fn refilter_tab(&mut self, k: usize) {
        let clock = Clock::system(self.utc_offset_min);
        let tags = self.tags().clone();
        let defs = if self.tags_enabled() { tags.defs.as_slice() } else { &[] };
        self.tabs.items[k].refilter_view(clock, defs);
    }

    pub(super) fn save_current_filter(&mut self) {
        let Some(text) = self.tab().filter.as_ref().map(Field::text).filter(|t| !t.trim().is_empty() && t.len() <= MAX_FILTER_LEN) else { return };
        let text = text.to_owned();
        self.settings.saved_filters.retain(|s| *s != text);
        self.settings.saved_filters.insert(0, text);
        self.settings.saved_filters.truncate(MAX_SAVED);
        self.dirty = true;
    }

    pub(super) fn choose_saved_filter(&mut self, text: &str) {
        self.open_filter();
        if let Some(filter) = &mut self.tab_mut().filter {
            filter.edit.set(text);
            self.filter_changed();
        }
    }

    pub(super) fn open_saved_filters(&mut self) {
        let items = self.settings.saved_filters.iter().filter(|text| self.tags_enabled() || !crate::tags::has_tag_term(text)).map(|s| (s.clone(), String::new())).collect();
        self.open_pick(super::palette::Palette::new(super::palette::Pick::SavedFilters, items, ""));
    }

    pub(super) fn remove_saved_filter(&mut self, text: &str) {
        self.settings.saved_filters.retain(|s| s != text);
    }

    pub(super) fn set_saved_filters(&mut self, mut items: Vec<String>) {
        let mut seen = crate::hash::FxHashSet::default();
        items.retain(|s| !s.trim().is_empty() && s.len() <= MAX_FILTER_LEN && seen.insert(s.clone()));
        items.truncate(MAX_SAVED);
        self.settings.saved_filters = items;
    }

    fn complete_filter(&mut self) -> bool {
        let Some(f) = self.tab().filter.as_ref() else { return false };
        let (range, suggestions) = filter_completions(f.text(), f.edit.caret, self.tag_defs());
        let Some(mut hint) = suggestions.into_iter().find(|s| *s != f.text()[range.clone()]) else { return false };
        if !hint.ends_with(':') {
            hint.push(' ');
        }
        if let Some(f) = self.tab_mut().filter.as_mut() {
            f.edit.move_to(range.start, false);
            f.edit.move_to(range.end, true);
            f.insert(&hint);
        }
        self.filter_changed();
        true
    }
    pub(super) fn open_filter(&mut self) {
        self.tab_mut().filter.get_or_insert_with(Field::default).edit.select_all();
        self.focus = Focus::Filter;
        self.layout();
        self.dirty = true;
    }

    pub(super) fn close_filter(&mut self) {
        self.tab_mut().reset_filter();
        self.leave_subfolder_search();
        self.compute_dir_sizes();
        self.reveal_focus(true);
        if self.focus == Focus::Filter {
            self.focus = Focus::List;
        }
        self.layout();
        self.dirty = true;
    }

    fn filter_changed(&mut self) {
        self.refilter_tab(self.tabs.cur);
        let t = self.tab_mut();
        t.scroll = 0.0;
        t.scroll_target = 0.0;
        self.compute_dir_sizes();
        self.dirty = true;
    }

    pub(super) fn filter_key(&mut self, key: Key, m: Mods) -> bool {
        if key == Key::Tab && m == Mods::default() && self.complete_filter() {
            return true;
        }
        let Some(f) = self.tabs.items[self.tabs.cur].filter.as_mut() else {
            self.focus = Focus::List;
            return false;
        };
        match key {
            Key::Escape => self.close_filter(),
            Key::Enter => {
                self.focus = Focus::List;
                let t = self.tab_mut();
                if t.view.as_ref().is_some_and(|v| v.focus.is_none()) {
                    t.move_focus(1, Mods::default());
                    self.reveal_focus(false);
                }
            }
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => {
                self.focus = Focus::List;
                return false;
            }
            _ => match f.key(key, m) {
                FieldKey::Edited { changed, action } => {
                    match action {
                        EditAction::Copy(s) => self.effects.push(Effect::SetClipboard(s)),
                        EditAction::Paste => self.effects.push(Effect::Paste),
                        _ => {}
                    }
                    if changed {
                        self.filter_changed();
                    }
                }
                FieldKey::Ignored => return !m.ctrl && !m.alt && !matches!(key, Key::F(_) | Key::Tab),
            },
        }
        self.dirty = true;
        true
    }

    pub(super) fn filter_insert(&mut self, s: &str) -> bool {
        let Some(f) = self.tabs.items[self.tabs.cur].filter.as_mut() else { return false };
        f.insert(s);
        self.filter_changed();
        true
    }

    pub(super) fn filter_click(&mut self, x: f32, clicks: u8, extend: bool) {
        if self.tab().filter.is_none() {
            self.open_filter();
        }
        if let Some(f) = self.tabs.items[self.tabs.cur].filter.as_mut() {
            f.click(x, clicks, extend);
            self.focus = Focus::Filter;
        }
    }

    pub(super) fn layout_filter(&mut self) {
        let bar = self.status_face();
        let typing = self.focus == Focus::Filter || self.tab().filter.as_ref().is_some_and(|f| !f.text().is_empty());
        self.nav.filter = if bar.h <= 0.0 { FilterRects::default() } else { FilterRects::place(bar, bar.w / 3.0, typing, self.scale) };
    }

    pub(super) fn filter_text_w<B: TextBackend>(&self, g: &mut Gfx<B>, field: Option<&Field>, focused: bool) -> f32 {
        let typed = field.map_or(0.0, |f| g.measure(f.text(), self.ui_font(12.0)));
        if focused {
            typed + g.measure(&self.preedit.text, self.ui_font(12.0))
        } else {
            typed
        }
    }

    pub(super) fn size_filter<B: TextBackend>(&mut self, g: &mut Gfx<B>, right: f32) {
        self.layout_filter();
        let text_w = self.filter_text_w(g, self.tab().filter.as_ref(), self.focus == Focus::Filter);
        let (room, scale) = (self.layout.status.w / 2.0, self.scale);
        self.nav.filter.grow(text_w, room, scale);
        self.fit_filter(right);
    }

    fn fit_filter(&mut self, right: f32) {
        let min = self.s(MIN_W);
        let r = &mut self.nav.filter;
        let excess = r.field.right() - right.max(r.field.x + min);
        if excess > 0.0 {
            r.field.w -= excess;
            r.inner.w = (r.inner.w - excess).max(0.0);
            r.close.x -= excess;
        }
    }

    pub(super) fn filter_hit(&self, x: f32, y: f32) -> Option<Hit> {
        let r = &self.nav.filter;
        if r.close.contains(x, y) {
            return Some(Hit::FilterClose);
        }
        r.field.contains(x, y).then_some(Hit::FilterField)
    }

    pub(super) fn paint_filter_frame<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, r: &FilterRects, focused: bool, field_hit: Hit, close_hit: Hit) {
        let (field, close, s4) = (r.field, r.close, self.s(4.0));
        let lit = if focused { 0.0 } else { self.lit(field_hit).max(self.lit(close_hit)) };
        if lit > 0.0 {
            g.dl.round_rect(field, super::widgets::faded(t.button_hover, lit), s4);
        }
        if focused {
            g.dl.outline(field, t.input_border, s4, 1.0);
        }
        centered(g, Rect::new(field.x + s4, field.y, self.s(18.0), field.h), G_FILTER, self.icon_font(11.0), t.text_dim);
        if close.w > 0.0 {
            let lit = self.lit(close_hit);
            if lit > 0.0 {
                g.dl.round_rect(close, super::widgets::faded(t.button_hover, lit), s4);
            }
            centered(g, close, G_CLOSE, self.icon_font(8.0), t.text_dim);
        }
    }

    pub(super) fn draw_filter<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, arena: &bumpalo::Bump) {
        let r = &self.nav.filter;
        if r.field.w <= 0.0 {
            return;
        }
        let rects = *r;
        let (field, inner) = (r.field, r.inner);
        let focused = self.active && self.focus == Focus::Filter;
        let (s4, scale) = (self.s(4.0), self.scale);
        let font = self.ui_font(12.0);
        self.paint_filter_frame(g, t, &rects, focused, Hit::FilterField, Hit::FilterClose);
        if let Some(f) = self.tab().filter.as_ref().filter(|_| focused && self.nav.palette.is_none()) {
            let (_, suggestions) = filter_completions(f.text(), f.edit.caret, self.tag_defs());
            if !suggestions.is_empty() {
                let text = crate::tr!(crate::i18n::S::FilterCompletions, choices = suggestions.join("  "));
                let room = (self.size.0 - field.x - self.s(8.0)).max(0.0);
                let width = (g.measure(&text, font) + self.s(16.0)).min(room);
                let r = Rect::new(field.x, field.y - self.s(27.0), width, self.s(24.0));
                g.dl.round_rect(r, t.input_bg, s4);
                g.dl.outline(r, t.input_border, s4, 1.0);
                let m = g.metrics(font);
                let y = (r.y + (r.h + m.ascent - m.descent) / 2.0).round();
                g.text(r.x + self.s(8.0), y, &text, font, t.text, (r.w - self.s(16.0)).max(0.0));
            }
        }
        let placeholder = self.filter_placeholder(arena);
        match self.tabs.items[self.tabs.cur].filter.as_mut() {
            Some(f) => f.draw(g, t, inner, font, focused, placeholder, scale, Some(&self.preedit)),
            None => {
                let m = g.metrics(font);
                let y = (inner.y + (inner.h + m.ascent - m.descent) / 2.0).round();
                g.text(inner.x, y, placeholder, font, t.text_dim, inner.w);
            }
        }
    }
}
