use super::menu::{paint_command_icon, Mark, MenuItem};
use super::widgets::{baseline, Edge, Paint, Unfold};
use crate::input::Key;
use crate::render::Rect;
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::theme::{ink_on, Theme};
use std::time::Instant;

const ROW_H: f32 = 28.0;
const SEPARATOR_H: f32 = 9.0;
const PAD: f32 = 4.0;
const LABEL_X: f32 = 32.0;
const MARK: f32 = 14.0;
const KEYS_GAP: f32 = 40.0;
const ARROW_W: f32 = 28.0;
const MIN_W: f32 = 160.0;
const RADIUS: f32 = 6.0;
const ARM_DISTANCE: f32 = 4.0;
const FONT_PX: f32 = 13.0;
const ICON_PX: f32 = 11.0;
const G_SUBMENU: &str = "\u{E76C}";
const OFF: u8 = 0x70;
const SCROLLBAR_W: f32 = 6.0;

#[derive(Clone, Debug, PartialEq)]
pub enum MenuOutcome {
    Open,
    Command(usize),
    Toggled(usize),
    Closed,
    Pin(String, bool, Rect),
}

enum Node {
    Command { label: String, keys: String, checked: bool, stay: bool, mark: Mark, id: usize, icon: &'static str, disabled: bool },
    Submenu { label: String, list: usize },
    Header(String),
    Separator,
}

impl Node {
    fn label(&self) -> &str {
        match self {
            Node::Command { label, .. } | Node::Submenu { label, .. } | Node::Header(label) => label,
            Node::Separator => "",
        }
    }

    fn selectable(&self) -> bool {
        matches!(self, Node::Command { disabled: false, .. } | Node::Submenu { .. })
    }

    fn height(&self, scale: f32) -> f32 {
        (if matches!(self, Node::Separator) { SEPARATOR_H } else { ROW_H }) * scale
    }
}

pub(super) struct Entry<'a> {
    pub key: usize,
    pub name: &'a str,
    pub keys: &'a str,
    pub rect: Rect,
    pub depth: usize,
    pub checked: bool,
    pub disabled: bool,
    pub hot: bool,
    pub expanded: Option<bool>,
}

pub(super) const fn submenu_key(at: usize) -> usize {
    usize::MAX - at
}

pub(super) fn clip_row(r: Rect, clip: Rect) -> Option<Rect> {
    let (y, bottom) = (r.y.max(clip.y), r.bottom().min(clip.bottom()));
    (bottom > y).then(|| Rect::new(r.x, y, r.w, bottom - y))
}

struct List {
    nodes: Vec<Node>,
    width: f32,
    height: f32,
}

#[derive(Clone, Copy, PartialEq)]
struct Panel {
    list: usize,
    rect: Rect,
    hot: Option<usize>,
    scroll: f32,
    born: Option<Instant>,
}

pub struct MenuView {
    lists: Vec<List>,
    panels: Vec<Panel>,
    bounds: Rect,
    scale: f32,
    start: (f32, f32),
    armed: bool,
    glow: super::widgets::Glow<(usize, usize)>,
    glow_at: Option<Instant>,
    unfold_at: Option<Instant>,
}

struct Measure<'a, B: TextBackend> {
    g: &'a mut Gfx<B>,
    font: FontStyle,
    scale: f32,
    next_id: usize,
}

impl<B: TextBackend> Measure<'_, B> {
    fn flatten(&mut self, items: &[MenuItem], lists: &mut Vec<List>) -> usize {
        let at = lists.len();
        lists.push(List { nodes: Vec::new(), width: 0.0, height: 0.0 });
        let s = self.scale;
        let (mut width, mut height) = (MIN_W * s, 2.0 * PAD * s);
        let mut nodes = Vec::with_capacity(items.len());
        for item in items {
            let node = match item {
                MenuItem::Command { label, keys, checked, stay, mark, icon, disabled, .. } => {
                    self.next_id += 1;
                    Node::Command { label: label.clone(), keys: keys.clone(), checked: *checked, stay: *stay, mark: *mark, id: self.next_id - 1, icon, disabled: *disabled }
                }
                MenuItem::Submenu { label, items } => Node::Submenu { label: label.clone(), list: self.flatten(items, lists) },
                MenuItem::Header(label) => Node::Header(label.clone()),
                MenuItem::Separator => Node::Separator,
            };
            let keys = match &node {
                Node::Command { keys, .. } if !keys.is_empty() => KEYS_GAP * s + self.g.measure(keys, self.font),
                _ => 0.0,
            };
            if !matches!(node, Node::Separator) {
                width = width.max((LABEL_X * s + self.g.measure(node.label(), self.font) + keys + (ARROW_W + PAD) * s).ceil());
            }
            height += node.height(s);
            nodes.push(node);
        }
        lists[at] = List { nodes, width, height };
        at
    }
}

impl MenuView {
    pub(super) fn set_disabled(&mut self, command: usize, value: bool) {
        for list in &mut self.lists {
            for node in &mut list.nodes {
                if let Node::Command { id, disabled, .. } = node {
                    if *id == command {
                        *disabled = value;
                    }
                }
            }
        }
    }

    pub fn new<B: TextBackend>(items: &[MenuItem], x: f32, y: f32, bounds: Rect, scale: f32, g: &mut Gfx<B>) -> Self {
        let mut lists = Vec::new();
        Measure { g, font: font(scale), scale, next_id: 0 }.flatten(items, &mut lists);
        let (w, h) = (lists[0].width, lists[0].height.min(bounds.h));
        let below = y + h <= bounds.bottom();
        let top = if below {
            y
        } else if y - h >= bounds.y {
            y - h
        } else {
            bounds.bottom() - h
        };
        let mut view = Self { lists, panels: Vec::new(), bounds, scale, start: (x, y), armed: false, glow: Default::default(), glow_at: None, unfold_at: None };
        let rect = view.fit(w, h, x, x, top);
        view.panels.push(Panel { list: 0, rect, hot: None, scroll: 0.0, born: None });
        view
    }

    pub fn align_right(&mut self, right: f32) {
        let b = self.bounds;
        if let Some(p) = self.panels.first_mut() {
            p.rect.x = (right - p.rect.w).min(b.right() - p.rect.w).max(b.x);
        }
    }

    pub(super) fn align_dropdown(&mut self, anchor: Rect) {
        let b = self.bounds;
        let gap = (4.0 * self.scale).round();
        let above = (anchor.y - gap - b.y).max(0.0);
        let below = (b.bottom() - anchor.bottom() - gap).max(0.0);
        let list = &self.lists[0];
        let down = list.height <= below || below >= above;
        let h = list.height.min(if down { below } else { above });
        let w = anchor.w.min(b.w);
        let y = if down { anchor.bottom() + gap } else { anchor.y - gap - h };
        self.start = (anchor.x, if down { anchor.bottom() } else { anchor.y });
        self.panels[0].rect = Rect::new(anchor.x.clamp(b.x, b.right() - w), y, w, h);
        self.panels[0].hot = list.nodes.iter().position(|n| matches!(n, Node::Command { checked: true, .. }));
        self.reveal(0);
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = Entry<'_>> + '_ {
        self.panels.iter().enumerate().flat_map(move |(depth, p)| {
            let clip = p.rect.inset(0.0, PAD * self.scale);
            self.rows(p).filter_map(move |(row, r)| {
                let hot = p.hot == Some(row) && self.panels.get(depth + 1).is_none_or(|child| child.hot.is_none());
                let rect = clip_row(r, clip)?;
                match &self.lists[p.list].nodes[row] {
                    Node::Command { id, label, keys, checked, disabled, .. } => Some(Entry { key: *id, name: label, keys, rect, depth, checked: *checked, disabled: *disabled, hot, expanded: None }),
                    Node::Submenu { label, list } => {
                        let open = self.panels.get(depth + 1).is_some_and(|child| child.list == *list);
                        Some(Entry { key: submenu_key(*list), name: label, keys: "", rect, depth, checked: false, disabled: false, hot, expanded: Some(open) })
                    }
                    Node::Header(_) | Node::Separator => None,
                }
            })
        })
    }

    pub(super) fn point(&mut self, key: usize, invoke: bool) -> Option<MenuOutcome> {
        let (k, row) = (0..self.panels.len()).find_map(|k| {
            let row = self.lists[self.panels[k].list].nodes.iter().position(|node| match node {
                Node::Command { id, .. } => *id == key,
                Node::Submenu { list, .. } => submenu_key(*list) == key,
                Node::Header(_) | Node::Separator => false,
            })?;
            Some((k, row))
        })?;
        let was_open = self.panels.len() > k + 1 && self.panels[k].hot == Some(row);
        if matches!(self.lists[self.panels[k].list].nodes[row], Node::Submenu { .. }) {
            if invoke && !was_open {
                self.focus(k, Some(row));
            } else {
                self.panels.truncate(k + 1);
                self.panels[k].hot = Some(row);
            }
            self.reveal(k);
            return Some(MenuOutcome::Open);
        }
        self.focus(k, Some(row));
        self.reveal(k);
        Some(if invoke { self.pick(k, row).unwrap_or(MenuOutcome::Open) } else { MenuOutcome::Open })
    }

    pub fn panels(&self) -> impl Iterator<Item = Rect> + '_ {
        self.panels.iter().map(|p| p.rect)
    }

    #[cfg(test)]
    pub fn scrolled(&self) -> f32 {
        self.panels.first().map_or(0.0, |p| p.scroll)
    }

    pub fn wheel(&mut self, at: Option<(f32, f32)>, dy: f32) -> bool {
        let k = at.and_then(|(x, y)| self.panels.iter().rposition(|p| p.rect.contains(x, y))).unwrap_or(self.panels.len().saturating_sub(1));
        let Some(p) = self.panels.get(k).copied() else { return false };
        let max = self.max_scroll(&p);
        let to = (p.scroll - dy * 3.0 * ROW_H * self.scale).clamp(0.0, max);
        self.panels[k].scroll = to;
        self.panels.truncate(k + 1);
        to != p.scroll
    }

    fn max_scroll(&self, p: &Panel) -> f32 {
        (self.lists[p.list].height - p.rect.h).max(0.0)
    }

    fn reveal(&mut self, k: usize) {
        let p = self.panels[k];
        let Some((_, row)) = p.hot.and_then(|h| self.rows(&p).nth(h)) else { return };
        let s = self.scale;
        let (top, bottom) = (p.rect.y + PAD * s, p.rect.bottom() - PAD * s);
        let shift = if row.y < top {
            row.y - top
        } else if row.bottom() > bottom {
            row.bottom() - bottom
        } else {
            0.0
        };
        self.panels[k].scroll = (p.scroll + shift).clamp(0.0, self.max_scroll(&p));
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.panels.iter().any(|p| p.rect.contains(x, y))
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> bool {
        if !self.armed && (x - self.start.0).hypot(y - self.start.1) > ARM_DISTANCE * self.scale {
            self.armed = true;
        }
        let before = self.panels.clone();
        match self.hit(x, y) {
            Some((k, row)) => self.focus(k, row),
            None => {
                if let Some(top) = self.panels.last_mut() {
                    top.hot = None;
                }
            }
        }
        before != self.panels
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) -> MenuOutcome {
        self.armed = true;
        if self.contains(x, y) {
            MenuOutcome::Open
        } else {
            MenuOutcome::Closed
        }
    }

    pub fn mouse_up(&mut self, x: f32, y: f32) -> MenuOutcome {
        if !self.armed {
            return MenuOutcome::Open;
        }
        let Some((k, Some(row))) = self.hit(x, y) else { return MenuOutcome::Open };
        if !self.lists[self.panels[k].list].nodes[row].selectable() {
            return MenuOutcome::Open;
        }
        if let Some(outcome) = self.pick(k, row) {
            return outcome;
        }
        self.focus(k, Some(row));
        MenuOutcome::Open
    }

    pub fn key(&mut self, key: Key) -> MenuOutcome {
        let k = self.panels.len() - 1;
        match key {
            Key::Escape | Key::Left if k > 0 => {
                self.panels.pop();
            }
            Key::Escape => return MenuOutcome::Closed,
            Key::Down | Key::Up | Key::Home | Key::End => self.step(key),
            Key::Char(c) => self.jump(c),
            Key::Right | Key::Enter | Key::Space => {
                let Some(row) = self.panels[k].hot else { return MenuOutcome::Open };
                match self.lists[self.panels[k].list].nodes[row] {
                    Node::Command { .. } if key != Key::Right => return self.pick(k, row).unwrap_or(MenuOutcome::Open),
                    Node::Submenu { .. } => {
                        self.focus(k, Some(row));
                        self.step(Key::Home);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        MenuOutcome::Open
    }

    fn pick(&mut self, k: usize, row: usize) -> Option<MenuOutcome> {
        let list = self.panels[k].list;
        match &mut self.lists[list].nodes[row] {
            Node::Command { disabled: true, .. } => None,
            Node::Command { stay: true, checked, id, .. } => {
                *checked = !*checked;
                Some(MenuOutcome::Toggled(*id))
            }
            Node::Command { id, .. } => Some(MenuOutcome::Command(*id)),
            _ => None,
        }
    }

    pub fn settle_unfold(&mut self, since: Instant, now: Instant, animate: bool) -> bool {
        for (n, p) in self.panels.iter_mut().enumerate() {
            p.born = Some(if n == 0 { since } else { p.born.unwrap_or(now) });
        }
        self.unfold_at = animate.then_some(now);
        animate && self.panels.iter().any(|p| p.born.is_some_and(|b| Unfold::running(b, now)))
    }

    fn unfold(&self, n: usize) -> Option<Unfold> {
        let (now, p) = (self.unfold_at?, self.panels.get(n)?);
        let edge = match n.checked_sub(1).and_then(|k| self.panels.get(k)) {
            Some(parent) => Edge::beside(p.rect, parent.rect),
            None => Edge::nearest(p.rect, self.start.1),
        };
        Unfold::at(p.born?, now, edge, self.scale)
    }

    pub fn settle_glow(&mut self, now: Instant, animate: bool) -> bool {
        let top = self.panels.last().and_then(|p| p.hot.filter(|&i| self.lists[p.list].nodes[i].selectable()).map(|i| (p.list, i)));
        self.glow_at = Some(now);
        self.glow.aim(top, animate, now)
    }

    pub fn draw<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme) {
        let s = self.scale;
        let (font, icons) = (font(s), FontStyle::new(FontFamily::Icons, ICON_PX * s, false));
        let mut p = Paint::new(g, t, s);
        let last = self.panels.len().saturating_sub(1);
        for (n, panel) in self.panels.iter().enumerate() {
            let r = panel.rect;
            let unfold = self.unfold(n);
            let at = p.g.dl.instances.len();
            p.frame(r);
            if let Some(u) = unfold {
                u.panel(&mut p.g.dl, at, r);
            }
            let max = self.max_scroll(panel);
            if max > 0.0 {
                p.g.dl.set_clip(Some(r.inset(0.0, PAD * s)));
            }
            let seen = |row: &Rect| row.bottom() > r.y && row.y < r.bottom();
            let count = self.rows(panel).filter(|(_, row)| seen(row)).count();
            for (k, (i, row)) in self.rows(panel).filter(|(_, row)| seen(row)).enumerate() {
                let at = p.g.dl.instances.len();
                self.draw_row(&mut p, panel, i, row, n == last, (font, icons));
                if let Some(u) = unfold {
                    let order = if u.edge() == Edge::Bottom { count - 1 - k } else { k };
                    u.item(&mut p.g.dl, at, order, u.shown(r));
                }
            }
            if max > 0.0 {
                p.g.dl.set_clip(None);
                let at = p.g.dl.instances.len();
                let track = Rect::new(r.right() - SCROLLBAR_W * s, r.y + PAD * s, SCROLLBAR_W * s - 2.0 * s, r.h - 2.0 * PAD * s);
                let content = self.lists[panel.list].height;
                let th = (track.h * r.h / content).max(16.0 * s).min(track.h);
                let thumb = Rect::new(track.x, track.y + (track.h - th) * panel.scroll / max, track.w, th);
                p.g.dl.round_rect(thumb, t.scrollbar, thumb.w / 2.0);
                if let Some(u) = unfold {
                    u.item(&mut p.g.dl, at, 0, u.shown(r));
                }
            }
        }
    }

    fn draw_row<B: TextBackend>(&self, p: &mut Paint<B>, panel: &Panel, i: usize, row: Rect, top: bool, (font, icons): (FontStyle, FontStyle)) {
        let (s, t, r) = (self.scale, p.t, panel.rect);
        let node = &self.lists[panel.list].nodes[i];
        if let Node::Separator = node {
            p.separator(row.x + PAD * s, row.y + row.h / 2.0, row.w - 2.0 * PAD * s);
            return;
        }
        let lit = match self.glow_at {
            Some(now) if top => self.glow.alpha((panel.list, i), now),
            _ => f32::from(u8::from(panel.hot == Some(i) && node.selectable())),
        };
        let hot = lit >= 0.5;
        if lit > 0.0 {
            p.g.dl.round_rect(row, super::widgets::faded(t.accent_fill, lit), RADIUS * s * 0.66);
        }
        let off = matches!(node, Node::Command { disabled: true, .. } | Node::Header(_));
        let (ink, dim) = match (hot, off) {
            (true, _) => (ink_on(t.accent_fill), ink_on(t.accent_fill)),
            (false, true) => (t.text_dim.alpha(OFF), t.text_dim.alpha(OFF)),
            (false, false) => (t.text, t.text_dim),
        };
        let text_y = baseline(p.g, row, font);
        let side = Rect::new(row.right() - ARROW_W * s, row.y, ARROW_W * s, row.h);
        let label_x = if matches!(node, Node::Header(_)) { row.x + PAD * s } else { r.x + LABEL_X * s };
        p.g.text(label_x, text_y, node.label(), font, if matches!(node, Node::Header(_)) { t.text_dim } else { ink }, side.x - label_x);
        if let Node::Command { icon, .. } = node {
            if !icon.is_empty() {
                paint_command_icon(p, Rect::new(row.x, row.y, LABEL_X * s - (row.x - r.x), row.h), icon, icons, if off && !hot { dim } else { ink });
            }
        }
        match node {
            Node::Command { keys, checked, mark, .. } => {
                if !keys.is_empty() {
                    let w = p.g.measure(keys, font);
                    p.g.text(side.x - w, text_y, keys, font, dim, f32::INFINITY);
                }
                let bx = Rect::new(side.x + (side.w - MARK * s) / 2.0, row.y + (row.h - MARK * s) / 2.0, MARK * s, MARK * s).snap();
                match (mark, checked) {
                    (Mark::Radio, on) => p.radio(bx, *on, None),
                    (Mark::Sort(desc), on) => p.radio(bx, *on, on.then_some((!*desc, FontStyle::new(FontFamily::Ui, 10.0 * s, false)))),
                    (Mark::Check, on) | (Mark::None, on @ true) => p.checkbox(bx, *on),
                    (Mark::None, false) => {}
                }
            }
            Node::Submenu { .. } => p.centered(side, G_SUBMENU, icons, ink),
            Node::Header(_) | Node::Separator => {}
        }
    }

    fn rows(&self, p: &Panel) -> impl Iterator<Item = (usize, Rect)> + '_ {
        let s = self.scale;
        let (x, w) = (p.rect.x + PAD * s, p.rect.w - 2.0 * PAD * s);
        let mut y = p.rect.y + PAD * s - p.scroll;
        self.lists[p.list].nodes.iter().enumerate().map(move |(i, n)| {
            let h = n.height(s);
            y += h;
            (i, Rect::new(x, y - h, w, h))
        })
    }

    fn hit(&self, x: f32, y: f32) -> Option<(usize, Option<usize>)> {
        let k = self.panels.iter().rposition(|p| p.rect.contains(x, y))?;
        let row = self.rows(&self.panels[k]).find(|(_, r)| r.contains(x, y)).map(|(i, _)| i);
        Some((k, row.filter(|&i| self.lists[self.panels[k].list].nodes[i].selectable())))
    }

    fn focus(&mut self, k: usize, row: Option<usize>) {
        let p = self.panels[k];
        let opened = self.panels.get(k + 1).map(|c| c.list);
        let sub = row.and_then(|i| match self.lists[p.list].nodes[i] {
            Node::Submenu { list, .. } => Some(list),
            _ => None,
        });
        self.panels[k].hot = row;
        if sub.is_some() && sub == opened {
            self.panels.truncate(k + 2);
            self.panels[k + 1].hot = None;
            return;
        }
        self.panels.truncate(k + 1);
        if let (Some(list), Some(i)) = (sub, row) {
            let anchor = self.rows(&p).nth(i).map_or(p.rect, |(_, r)| r);
            let (w, h) = (self.lists[list].width, self.lists[list].height);
            let s = self.scale;
            let h = h.min(self.bounds.h);
            let top = if anchor.y - PAD * s + h <= self.bounds.bottom() { anchor.y - PAD * s } else { self.bounds.bottom() - h };
            let rect = self.fit(w, h, p.rect.right() - PAD * s, p.rect.x + PAD * s, top);
            self.panels.push(Panel { list, rect, hot: None, scroll: 0.0, born: None });
        }
    }

    fn fit(&self, w: f32, h: f32, x: f32, flip_x: f32, y: f32) -> Rect {
        let b = self.bounds;
        let x = if x + w <= b.right() { x } else { flip_x - w };
        Rect::new(x.min(b.right() - w).max(b.x), y.min(b.bottom() - h).max(b.y), w, h)
    }

    fn selectable(&self, list: usize) -> Vec<usize> {
        self.lists[list].nodes.iter().enumerate().filter(|(_, n)| n.selectable()).map(|(i, _)| i).collect()
    }

    fn step(&mut self, key: Key) {
        let top = self.panels.len() - 1;
        let rows = self.selectable(self.panels[top].list);
        if rows.is_empty() {
            return;
        }
        let at = self.panels[top].hot.and_then(|h| rows.iter().position(|&r| r == h));
        let n = rows.len();
        let next = match (key, at) {
            (Key::Home, _) | (Key::Down, None) => 0,
            (Key::Down, Some(i)) => (i + 1) % n,
            (Key::Up, Some(i)) => (i + n - 1) % n,
            (Key::End | Key::Up, _) => n - 1,
            _ => return,
        };
        self.panels[top].hot = Some(rows[next]);
        self.reveal(top);
    }

    fn jump(&mut self, c: char) {
        let top = self.panels.len() - 1;
        let p = self.panels[top];
        let rows = self.selectable(p.list);
        let from = p.hot.and_then(|h| rows.iter().position(|&r| r == h)).map_or(0, |i| i + 1);
        let starts = |i: &usize| self.lists[p.list].nodes[*i].label().chars().next().is_some_and(|f| f.to_lowercase().eq(c.to_lowercase()));
        if let Some(&row) = rows.iter().cycle().skip(from).take(rows.len()).find(|i| starts(i)) {
            self.panels[top].hot = Some(row);
            self.reveal(top);
        }
    }
}

fn font(scale: f32) -> FontStyle {
    FontStyle::new(FontFamily::Ui, FONT_PX * scale, false)
}

#[cfg(test)]
#[path = "../../test/ui/popup.rs"]
mod tests;
