use super::*;
use crate::a11y::{Role, Tree};

#[derive(Default)]
pub(super) struct Fields {
    pub rows: Vec<Fact>,
    pub selected: Option<(usize, usize)>,
    pub card: bool,
    viewport: Rect,
    overlay: bool,
    origin: Option<f32>,
    portion: Option<Range<usize>>,
    count: usize,
}

#[derive(Default)]
pub(super) struct Fact {
    bounds: Rect,
    label: String,
    value: String,
    stops: Vec<(f32, usize)>,
}

impl Fact {
    fn offset(&self, x: f32) -> usize {
        self.stops.iter().min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs())).map_or(0, |p| p.1)
    }
}

impl Fields {
    pub fn begin(&mut self, overlay: bool) {
        if self.overlay != overlay {
            *self = Self::default();
        }
        self.overlay = overlay;
        self.card = false;
        self.count = 0;
    }

    pub fn finish(&mut self) {
        self.rows.truncate(self.count);
        if self.selected.is_some_and(|(a, b)| a.max(b) >= self.count) {
            self.selected = None;
            self.portion = None;
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.origin = None;
        self.portion = None;
    }

    pub fn at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.viewport.contains(x, y) {
            return None;
        }
        self.rows.iter().position(|f| f.bounds.contains(x, y))
    }

    pub(super) fn includes(&self, k: usize) -> bool {
        self.selected.is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&k))
    }

    pub fn copy(&self, unix: bool) -> Option<String> {
        let (a, b) = self.selected?;
        let rows = self.rows.get(a.min(b)..=a.max(b))?;
        if let [row] = rows {
            return Some(self.portion.clone().and_then(|r| row.value.get(r)).unwrap_or(&row.value).to_owned());
        }
        Some(rows.iter().map(|f| format!("{}\t{}", f.label, f.value)).collect::<Vec<_>>().join(if unix { "\n" } else { "\r\n" }))
    }

    pub(super) fn record(&mut self, b: Rect, r: Rect, label: &str, value: &str) -> Option<usize> {
        if self.overlay != self.card {
            return None;
        }
        self.viewport = b;
        let k = self.count;
        self.count += 1;
        if k == self.rows.len() {
            self.rows.push(Fact::default());
        }
        let selected = self.includes(k);
        let row = &mut self.rows[k];
        row.bounds = r;
        if row.value != value || row.label != label {
            label.clone_into(&mut row.label);
            value.clone_into(&mut row.value);
            if selected {
                self.selected = None;
                self.portion = None;
            }
        }
        row.stops.clear();
        Some(k)
    }

    pub(super) fn metric_selection<B: TextBackend>(&mut self, g: &mut Gfx<B>, k: usize, x: f32, font: FontStyle) -> Option<Rect> {
        let selected = self.includes(k);
        let row = &mut self.rows[k];
        let mut px = x;
        row.stops.push((x, 0));
        for (i, c) in row.value.char_indices() {
            px += g.measure(c.encode_utf8(&mut [0; 4]), font);
            if px > row.bounds.right() + 1.0 {
                break;
            }
            row.stops.push((px, i + c.len_utf8()));
        }
        if !selected {
            return None;
        }
        let mut area = row.bounds;
        if let Some(range) = &self.portion {
            let at = |n| row.stops.iter().find(|p| p.1 == n).map_or(x, |p| p.0);
            area.x = at(range.start);
            area.w = (at(range.end) - area.x).max(0.0);
        }
        Some(area)
    }

    pub fn drag(&mut self, x: f32, y: f32) -> bool {
        let (Some((a, _)), Some(origin)) = (self.selected, self.origin) else { return false };
        let Some(k) = self.at(x, y).or_else(|| self.rows.iter().position(|f| y < f.bounds.bottom())).or_else(|| self.rows.len().checked_sub(1)) else { return false };
        self.selected = Some((a, k));
        let row = &self.rows[k];
        let (start, end) = (row.offset(origin), row.offset(x));
        self.portion = (a == k && start != end).then_some(start.min(end)..start.max(end));
        true
    }
}

impl PreviewPane {
    pub(super) fn restore_cover(&mut self) {
        if let Some((content, scale, zoom, scroll)) = self.cover_origin.take() {
            self.content = *content;
            self.look.scale = scale;
            self.look.zoom = zoom;
            self.scroll = scroll;
            self.hscroll = 0.0;
        }
    }
}

impl App {
    pub(in crate::ui) fn shows_cover(&self) -> bool {
        self.preview.cover_origin.is_some()
    }

    pub(super) fn toggle_cover(&mut self) {
        let p = &mut self.preview;
        if p.cover_origin.is_some() {
            p.restore_cover();
        } else if matches!(p.content, Content::Basic(_) | Content::Media { video: false }) {
            if p.image.is_none() || p.look.card {
                return;
            }
            p.cover_origin = Some((Box::new(std::mem::take(&mut p.content)), p.look.scale, p.look.zoom, p.scroll));
            p.content = Content::Image;
            p.look.scale = Scale::Fit;
            p.scroll = 0.0;
            p.fields = Fields::default();
        } else {
            return;
        }
        self.focus = Focus::Preview;
        self.layout();
        self.dirty = true;
    }

    pub(super) fn facts_key(&mut self, key: Key, m: Mods) -> bool {
        if (key == Key::Enter && self.preview_rect(PaneHit::Cover).is_some() || key == Key::Escape && self.shows_cover()) && !m.ctrl && !m.alt && !m.shift {
            self.toggle_cover();
            return true;
        }
        let p = &mut self.preview;
        let f = &mut p.fields;
        if f.selected.is_none() && (matches!(p.content, Content::Doc(_) | Content::Json(_)) || p.visual.is_some() && !matches!(p.content, Content::Basic(_))) && (f.card || key != Key::Home || m.shift) {
            return false;
        }
        let Some(last) = f.rows.len().checked_sub(1) else { return false };
        let (anchor, cur) = f.selected.unwrap_or_default();
        match key {
            Key::Char('A') if m.ctrl && !m.alt && !m.shift => f.selected = Some((0, last)),
            Key::Escape if f.selected.is_some() => f.selected = None,
            Key::Up | Key::Down | Key::Home | Key::End if !m.alt && !m.ctrl => {
                let k = match key {
                    Key::Home => 0,
                    Key::End => last,
                    Key::Down if f.selected.is_some() => (cur + 1).min(last),
                    _ => cur.saturating_sub(1),
                };
                f.selected = Some((if m.shift { anchor } else { k }, k));
                let r = f.rows[k].bounds;
                let (area, scroll) = if f.card { (p.r.card, &mut p.card_scroll) } else { (p.r.body, &mut p.scroll) };
                let top = area.y + if f.card { 30.0 * self.scale } else { 0.0 };
                *scroll = (*scroll + (r.bottom() - area.bottom()).max(0.0) + (r.y - top).min(0.0)).max(0.0);
            }
            _ => return false,
        }
        if f.selected.is_some() && !f.card && matches!(p.content, Content::Doc(_) | Content::Json(_)) {
            p.pick = Pick::default();
        }
        f.origin = None;
        f.portion = None;
        true
    }

    pub(super) fn press_fact(&mut self, x: f32, y: f32, button: MouseButton) -> bool {
        let f = &mut self.preview.fields;
        let Some(k) = f.at(x, y) else { return false };
        if button == MouseButton::Right && f.includes(k) {
            self.preview_menu(x, y);
            return true;
        }
        self.preview.pick = Pick::default();
        self.preview.filtering = false;
        let anchor = if self.mods.shift { f.selected.map_or(k, |s| s.0) } else { k };
        f.selected = Some((anchor, k));
        f.origin = Some(x);
        f.portion = None;
        if button == MouseButton::Right {
            self.preview_menu(x, y);
        } else {
            self.drag = Drag::Preview { hit: PaneHit::Body, start: 0.0, size: 0.0 };
        }
        self.dirty = true;
        true
    }

    pub(super) fn record_field<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, y: f32, h: f32, label: &str, value: &str) {
        let b = self.preview.r.body;
        let r = Rect::new(b.x, b.y + y - self.preview.scroll, b.w, h);
        let x = b.x + (b.w * 0.34).round().min(self.s(110.0));
        let font = self.ui_font(12.5);
        let single = h == self.s(ROW);
        let f = &mut self.preview.fields;
        let Some(k) = f.record(b, r, label, value) else { return };
        let selected = f.includes(k);
        let row = &mut f.rows[k];
        if r.bottom() < b.y || r.y > b.bottom() {
            return;
        }
        if single {
            let mut px = x;
            row.stops.push((px, 0));
            for (i, c) in value.char_indices() {
                px += char_w(g, &mut self.preview.widths, c, font);
                if px > r.right() {
                    break;
                }
                row.stops.push((px, i + c.len_utf8()));
            }
        }
        if selected {
            let mut area = Rect { x, w: r.right() - x, ..r };
            if let Some(part) = &f.portion {
                let pos = |n| row.stops.iter().find(|p| p.1 == n).map_or(x, |p| p.0);
                area.x = pos(part.start);
                area.w = pos(part.end) - area.x;
            }
            g.dl.rect(area, t.selection);
        }
    }

    pub(in crate::ui) fn facts_accessibility(&self, t: &mut Tree, targets: &mut Vec<(u64, Hit)>, parent: usize) {
        if let Some(r) = self.preview_rect(PaneHit::Cover) {
            super::super::a11y::put(t, targets, parent, Hit::Preview(PaneHit::Cover), Role::Button, S::PreviewOpenCover.t(), r);
        } else if self.shows_cover() {
            if let Some(r) = self.preview_rect(PaneHit::Close) {
                super::super::a11y::put(t, targets, parent, Hit::Preview(PaneHit::Cover), Role::Button, S::ActionsNavBack.t(), r);
            }
        }
        for (i, row) in self.preview.fields.rows.iter().enumerate() {
            let k = t.add(parent, hash::hash(&("fact", self.preview.gen, i)), Role::Text, &row.label, row.bounds);
            t.nodes[k].value.clone_from(&row.value);
            t.nodes[k].selected = self.preview.fields.includes(i);
        }
    }
}
