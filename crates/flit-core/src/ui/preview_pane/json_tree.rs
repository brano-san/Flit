use super::*;
use crate::a11y::{Role, Tree};
use crate::hash::FxHashSet;
use crate::ui::tooltip::clipped;
use preview::json;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::ui) enum JsonCopy {
    Value,
    Key,
    Path,
}

#[derive(Default)]
struct Rows {
    ids: Vec<u32>,
    toggled: FxHashSet<u32>,
}

impl Rows {
    fn retained_bytes(&self) -> usize {
        (self.ids.capacity() + self.toggled.capacity()) * size_of::<u32>()
    }
}

#[derive(Default)]
struct Filtered {
    matched: Option<Vec<u32>>,
    visible: Rows,
}

pub(super) struct View {
    data: std::sync::Arc<json::Data>,
    normal: Rows,
    filtered: Option<Filtered>,
    pub selected: Option<u32>,
    clipped: Vec<u32>,
    top: f32,
    height: f32,
    room: f32,
    indent: f32,
}

impl View {
    pub fn new(tree: json::Tree) -> Self {
        Self { data: tree.data, normal: Rows { ids: tree.visible, ..Default::default() }, filtered: None, selected: None, clipped: Vec::new(), top: 0.0, height: 0.0, room: 0.0, indent: 0.0 }
    }

    pub fn retained_bytes(&self) -> usize {
        self.data.retained_bytes() + self.normal.retained_bytes() + self.filtered.as_ref().map_or(0, |f| f.matched.as_ref().map_or(0, Vec::capacity) * size_of::<u32>() + f.visible.retained_bytes())
    }

    pub fn rows(&self) -> &[u32] {
        self.filtered.as_ref().map_or(&self.normal, |f| &f.visible).ids.as_slice()
    }

    fn branch(&self, id: u32) -> bool {
        if self.data.nodes[id as usize].count == 0 {
            return false;
        }
        self.filtered.as_ref().is_none_or(|f| {
            let all = f.matched.as_ref().unwrap_or(&f.visible.ids);
            let at = all.partition_point(|&child| child <= id);
            all.get(at).is_some_and(|&child| self.data.nodes[child as usize].parent == id)
        })
    }

    fn expanded(&self, id: u32) -> bool {
        match &self.filtered {
            Some(f) => !f.visible.toggled.contains(&id),
            None => (self.data.nodes[id as usize].depth < 2) != self.normal.toggled.contains(&id),
        }
    }

    fn toggle(&mut self, at: usize) {
        let id = self.rows()[at];
        if !self.branch(id) {
            return;
        }
        let was_open = self.expanded(id);
        let (all, rows) = match &mut self.filtered {
            Some(f) => (Some(f.matched.get_or_insert_with(|| f.visible.ids.clone())), &mut f.visible),
            None => (None, &mut self.normal),
        };
        if !rows.toggled.remove(&id) {
            rows.toggled.insert(id);
        }
        let depth = self.data.nodes[id as usize].depth;
        let start = at + 1;
        if was_open {
            let end = start + rows.ids[start..].partition_point(|&child| self.data.contains_descendant(id, child));
            rows.ids.drain(start..end);
        } else {
            let mut limit = depth + 1;
            let filtered = all.is_some();
            let from = all.as_ref().map_or(id as usize + 1, |a| a.partition_point(|&k| k <= id));
            let end = all.as_ref().map_or(self.data.nodes.len(), |a| a.len());
            let mut children = Vec::new();
            for index in from..end {
                let child = all.as_ref().map_or(index as u32, |a| a[index]);
                let d = self.data.nodes[child as usize].depth;
                if d <= depth {
                    break;
                }
                if d <= limit {
                    children.push(child);
                    limit = d + u32::from((filtered || d < 2) != rows.toggled.contains(&child));
                }
            }
            rows.ids.splice(start..start, children);
        }
    }

    fn position(&self) -> Option<usize> {
        self.rows().binary_search(&self.selected?).ok()
    }

    fn navigate(&mut self, key: Key) -> bool {
        let Some(at) = self.position() else { return false };
        let id = self.rows()[at];
        let last = self.rows().len() - 1;
        match key {
            Key::Escape => self.selected = None,
            Key::Home => self.selected = Some(self.rows()[0]),
            Key::End => self.selected = Some(self.rows()[last]),
            Key::Down => self.selected = Some(self.rows()[(at + 1).min(last)]),
            Key::Up => self.selected = Some(self.rows()[at.saturating_sub(1)]),
            Key::Enter => self.toggle(at),
            Key::Right if self.branch(id) && self.expanded(id) => self.selected = self.rows().get(at + 1).copied(),
            Key::Right => self.toggle(at),
            Key::Left if self.branch(id) && self.expanded(id) => self.toggle(at),
            Key::Left => self.selected = Some(self.data.nodes[id as usize].parent),
            _ => return false,
        }
        true
    }

    fn reveal(&self, scroll: &mut f32, room: f32) {
        if let Some(at) = self.position() {
            let y = self.top + at as f32 * self.height;
            *scroll = scroll.clamp((y + self.height - room).min(y).max(0.0), y);
        }
    }

    fn arrow(&self, body: Rect, id: u32) -> f32 {
        body.x + (self.data.nodes[id as usize].depth as f32 * self.indent).min(body.w * 0.45)
    }
}

impl App {
    pub(super) fn filter_json(&mut self) {
        if !matches!(self.preview.content, Content::Json(_)) {
            return;
        }
        let gen = self.gen();
        let p = &mut self.preview;
        let query = p.query();
        let Content::Json(v) = &mut p.content else { return };
        v.selected = None;
        p.json_cancel.set(gen);
        if query.is_empty() {
            v.filtered = None;
        } else {
            self.effects.push(Effect::FilterJson(json::Filter { gen, cancel: p.json_cancel.clone(), data: v.data.clone(), query }));
        }
    }

    pub fn on_json_rows(&mut self, gen: u64, rows: Vec<u32>) {
        let p = &mut self.preview;
        if !p.json_cancel.is_current(gen) {
            return;
        }
        if let Content::Json(v) = &mut p.content {
            v.selected = None;
            v.filtered = Some(Filtered { visible: Rows { ids: rows, ..Default::default() }, ..Default::default() });
            p.scroll = 0.0;
            self.dirty = true;
        }
    }

    pub(super) fn json_key(&mut self, key: Key, m: Mods) -> bool {
        let p = &mut self.preview;
        let Content::Json(v) = &mut p.content else { return false };
        if p.look.card || p.fields.selected.is_some() || v.selected.is_none() || m.shift || m.alt {
            return false;
        }
        if m.ctrl {
            if matches!(key, Key::Char('C') | Key::Insert) {
                self.copy_json(JsonCopy::Value);
                return true;
            }
            return false;
        }
        if !v.navigate(key) {
            return false;
        }
        v.reveal(&mut p.scroll, p.r.body.h);
        true
    }

    pub(in crate::ui) fn copy_json(&mut self, what: JsonCopy) {
        let Content::Json(v) = &self.preview.content else { return };
        let Some(id) = v.selected else { return };
        let text = match what {
            JsonCopy::Value => v.data.value(id).into_owned(),
            JsonCopy::Key => v.data.key(id).into_owned(),
            JsonCopy::Path => v.data.path(id),
        };
        self.effects.push(Effect::SetClipboard(text));
    }

    pub(super) fn json_menu(&mut self, x: f32, y: f32) -> bool {
        let Content::Json(v) = &self.preview.content else { return false };
        let Some(id) = v.selected else { return false };
        let menu = self.collect(|_, m| {
            let keys = m.keys.first_text("text.copy").unwrap_or_default();
            m.entry(Cmd::JsonCopy(JsonCopy::Value), S::PreviewJsonCopyValue.t(), keys, Mark::None, false, false);
            m.entry(Cmd::JsonCopy(JsonCopy::Key), S::PreviewJsonCopyKey.t(), Default::default(), Mark::None, false, id == 0);
            m.entry(Cmd::JsonCopy(JsonCopy::Path), S::PreviewJsonCopyPath.t(), Default::default(), Mark::None, false, false);
        });
        self.flit_menu(x, y, menu);
        true
    }

    pub(super) fn press_json(&mut self, id: u32, x: f32, y: f32, button: MouseButton, clicks: u8) {
        let p = &mut self.preview;
        let Content::Json(v) = &p.content else { return };
        let arrow = v.arrow(p.r.body, id);
        let toggle = button == MouseButton::Left && if x >= arrow && x < arrow + v.indent { clicks == 1 } else { clicks == 2 };
        let gen = p.gen;
        self.json_action(gen, id, toggle);
        if button == MouseButton::Right {
            self.json_menu(x, y);
        }
    }

    pub(in crate::ui) fn json_action(&mut self, gen: u64, id: u32, toggle: bool) {
        let p = &mut self.preview;
        let Content::Json(v) = &mut p.content else { return };
        if p.gen != gen || p.holding || p.look.card {
            return;
        }
        let Ok(at) = v.rows().binary_search(&id) else { return };
        self.focus = Focus::Preview;
        p.filtering = false;
        p.fields.clear_selection();
        v.selected = Some(id);
        if toggle {
            v.toggle(at);
        }
        v.reveal(&mut p.scroll, p.r.body.h);
        self.dirty = true;
    }

    pub(in crate::ui) fn json_tip(&self, id: u32) -> Option<String> {
        let Content::Json(v) = &self.preview.content else { return None };
        if !v.clipped.contains(&id) {
            return None;
        }
        let key = v.data.label(id);
        let value = v.data.display(id).0;
        Some(format!("{}: {}", clipped(&key, 16_384), clipped(&value, 65_536)))
    }

    pub(in crate::ui) fn json_accessibility(&self, t: &mut Tree, targets: &mut Vec<(u64, Hit)>, parent: usize) -> Option<usize> {
        let p = &self.preview;
        let Content::Json(v) = &p.content else { return None };
        if p.holding || p.look.card {
            return None;
        }
        let tree = t.add(parent, hash::hash(&("json", p.gen)), Role::Tree, "JSON", p.r.body);
        let mut selected = None;
        for &(bounds, hit) in &p.buttons {
            let PaneHit::JsonRow(id) = hit else { continue };
            let name = format!("{}: {}", clipped(&v.data.label(id), 2048), clipped(&v.data.display(id).0, 2048));
            let k = crate::ui::a11y::put(t, targets, tree, Hit::Preview(PaneHit::JsonAction(p.gen, id)), Role::TreeItem, &name, bounds);
            let n = &mut t.nodes[k];
            n.level = Some(v.data.nodes[id as usize].depth + 1);
            n.expanded = v.branch(id).then(|| v.expanded(id));
            n.selected = v.selected == Some(id);
            if n.selected {
                selected = Some(k);
            }
        }
        selected
    }

    pub(super) fn draw_json<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) -> f32 {
        let sc = self.scale;
        let font = FontStyle::new(FontFamily::Mono, super::super::options::mono_px(self.settings.opts.inspector_size) * sc, false);
        let icon = self.icon_font(23.0);
        let decimal = self.style.decimal;
        let p = &mut self.preview;
        let b = p.r.body;
        let (Content::Json(v), Some(s)) = (&mut p.content, &p.subject) else { return 0.0 };
        let key = hash::hash(&(b.w.to_bits(), sc.to_bits(), decimal, crate::i18n::lang()));
        if p.doc.as_ref().is_none_or(|l| l.key != key) {
            let summary = summary::Summary::json(g, &v.data, s.entry.map_or(0, |e| e.size), b.w, sc, decimal);
            p.doc = Some(DocLayout { key, summary: Some(summary), ..Default::default() });
        }
        let Some(summary) = p.doc.as_ref().and_then(|l| l.summary.as_ref()) else { return 0.0 };
        let m = g.metrics(font);
        let h = ((m.ascent + m.descent) * 1.4).round().max((ROW * sc).round());
        let indent = (h * 0.85).round();
        let resized = v.room != b.h || v.height != h;
        v.room = b.h;
        v.height = h;
        v.indent = indent;
        v.top = summary.height();
        v.clipped.clear();
        if resized {
            v.reveal(&mut p.scroll, b.h);
        }
        let extent = v.top + v.rows().len().max(1) as f32 * h;
        p.scroll = p.scroll.min((extent - b.h).max(0.0));
        let body = Rect { y: b.y - p.scroll, ..b };
        summary.record(&mut p.fields, b, body, g, t);
        if v.top > p.scroll {
            summary.draw(g, t, body, &s.title, icon);
        }
        if v.rows().is_empty() {
            g.text(b.x, body.y + v.top + m.ascent, S::PreviewFilterNoMatch.t(), font, t.text_dim, b.w);
        }
        let first = ((p.scroll - v.top) / h).floor() as usize;
        let end = (((p.scroll + b.h - v.top) / h).ceil() as usize).min(v.rows().len());
        let mut label = String::new();
        let mut scratch = String::new();
        for at in first..end {
            let id = v.rows()[at];
            let y = body.y + v.top + at as f32 * h;
            let row = Rect::new(b.x, y, b.w, h);
            let top = y.max(b.y);
            let hit = Rect::new(b.x, top, b.w, (row.bottom().min(b.bottom()) - top).max(0.0));
            if !p.look.card {
                p.buttons.push((hit, PaneHit::JsonRow(id)));
            }
            if v.selected == Some(id) {
                g.dl.round_rect(row, if self.focus == Focus::Preview { t.selection } else { t.selection_inactive }, 4.0 * sc);
            } else if self.hover == Hit::Preview(PaneHit::JsonRow(id)) {
                g.dl.round_rect(row, t.hover, 4.0 * sc);
            }
            let x = v.arrow(b, id);
            if v.branch(id) {
                g.dl.chevron((x + indent * 0.5, y + h * 0.5), 8.0 * sc, if v.expanded(id) { 90.0 } else { 0.0 }, (1.25 * sc).max(1.0), t.text_dim);
            }
            let x = x + indent;
            let base = (y + (h + m.ascent - m.descent) * 0.5).round();
            let key = v.data.label_in(id, Some(&mut scratch));
            let long_key = key.len() > 1024;
            label.clear();
            label.extend(clipped(&key, 1024).chars().map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }));
            label.push_str(": ");
            let room = (b.right() - x).max(0.0);
            let kw = g.measure(&label, font);
            let w = kw.min(room * 0.6);
            g.text(x, base, &label, font, t.text, w);
            let (value, tone) = v.data.display_in(id, Some(&mut scratch));
            let text = clipped(&value, 2048);
            if kw > w || g.measure(text, font) > room - w || text.len() < value.len() || long_key {
                v.clipped.push(id);
            }
            g.text(x + w, base, text, font, tone_color(t, self.dark, tone), room - w);
        }
        extent
    }
}
