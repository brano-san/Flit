use super::dock::Dock;
use super::filter::FilterRects;
use super::home::Home;
use super::menu::Menu;
use super::sidebar::PlaceCmd;
use super::widgets::Paint;
use super::{row_hit, App, Drag, DragEvent, Effect, Focus, Hit, Layout, Tab, WindowCmd, CAPTION_W, G_CLOSE, G_MAX, G_MIN, G_RESTORE, MAX_OPEN, TAB_H};
use crate::i18n::S;
use crate::input::{CursorIcon, Event};
use crate::location::Location;
use crate::provider::{ProviderEvent, TabId};
use crate::render::Rect;
use crate::sort::ViewSpec;
use crate::text::{Gfx, TextBackend};
use crate::theme::{Area, Palette, Theme};
use bumpalo::Bump;
use serde::{Deserialize, Serialize};
use std::time::Instant;

const MIN: f32 = 75.0;
const GRIP: f32 = 3.0;
const WHEEL_STEP: f32 = 24.0;
const BUTTON_W: f32 = 36.0;
const G_MENU: &str = "\u{E700}";
const G_QUICK: &str = "\u{E8A0}";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    Leaf { tabs: u32, cur: u32 },
    Group { down: bool, kids: Vec<(Shape, f32)> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelsSession {
    pub root: Shape,
    pub active: u32,
}

type Kids = Vec<(Node, f32)>;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Node {
    Leaf(u32),
    Group { down: bool, kids: Kids },
}

#[derive(Default)]
pub(super) struct Panel {
    pub id: u32,
    pub tabs: Vec<Tab>,
    pub cur: usize,
    pub layout: Layout,
    filter: FilterRects,
    home: Home,
    checks: super::details::Checks,
    crumb_shift: (f32, Option<Location>),
    pub rect: Rect,
    rows: Option<(u64, u32, u32)>,
}

#[derive(Clone, Debug)]
pub(super) struct Sep {
    pub rect: Rect,
    pub down: bool,
    path: Vec<usize>,
    at: usize,
    room: f32,
    sides: [Rect; 2],
    leaves: [u32; 2],
}

pub(super) struct Panels {
    pub list: Vec<Panel>,
    pub root: Node,
    pub here: u32,
    pub active: u32,
    next: u32,
    pub seps: Vec<Sep>,
    pub caption: [Rect; 3],
    pub buttons: crate::input::WindowButtons,
    pub menu: Rect,
    pub quick: Rect,
    pub left: f32,
    right: f32,
    inset: f32,
    hover: Option<(u32, Hit)>,
    pub growing: Option<(u32, Instant)>,
    pub closing: Option<(Node, u32, Instant)>,
    pub status: Vec<(u32, super::widgets::Tween)>,
    pub(super) cycle_from: Option<u32>,
}

pub(super) const SPLIT: std::time::Duration = std::time::Duration::from_millis(150);

fn grown(root: &Node, id: u32, k: f32) -> Node {
    let mut root = root.clone();
    let mut path = Vec::new();
    if path_of(&root, id, &mut path) {
        if let Some((&at, parent)) = path.split_last() {
            if let Node::Group { kids, .. } = node_mut(&mut root, parent) {
                kids[at].1 *= k;
            }
        }
    }
    root
}

impl Default for Panels {
    fn default() -> Self {
        Self {
            list: vec![Panel::default()],
            root: Node::Leaf(0),
            here: 0,
            active: 0,
            next: 1,
            seps: Vec::new(),
            caption: Default::default(),
            buttons: Default::default(),
            menu: Rect::default(),
            quick: Rect::default(),
            left: 0.0,
            right: 0.0,
            inset: 0.0,
            hover: None,
            growing: None,
            closing: None,
            status: Vec::new(),
            cycle_from: None,
        }
    }
}

fn leaves(n: &Node, out: &mut Vec<u32>) {
    match n {
        Node::Leaf(id) => out.push(*id),
        Node::Group { kids, .. } => kids.iter().for_each(|(k, _)| leaves(k, out)),
    }
}

fn path_of(n: &Node, id: u32, path: &mut Vec<usize>) -> bool {
    match n {
        Node::Leaf(l) => *l == id,
        Node::Group { kids, .. } => kids.iter().enumerate().any(|(k, (kid, _))| {
            path.push(k);
            path_of(kid, id, path) || {
                path.pop();
                false
            }
        }),
    }
}

fn node_mut<'a>(n: &'a mut Node, path: &[usize]) -> &'a mut Node {
    let fits = matches!((path.first(), &*n), (Some(&k), Node::Group { kids, .. }) if k < kids.len());
    match (fits, n) {
        (true, Node::Group { kids, .. }) => node_mut(&mut kids[path[0]].0, &path[1..]),
        (_, n) => n,
    }
}

fn normalize(n: &mut Node) {
    let Node::Group { down, kids } = n else { return };
    kids.iter_mut().for_each(|(k, _)| normalize(k));
    let mut flat = Vec::with_capacity(kids.len());
    for (k, w) in std::mem::take(kids) {
        match k {
            Node::Group { down: d, kids: inner } if d == *down => {
                let total: f32 = inner.iter().map(|k| k.1).sum::<f32>().max(f32::EPSILON);
                flat.extend(inner.into_iter().map(|(k, x)| (k, w * x / total)));
            }
            k => flat.push((k, w)),
        }
    }
    *kids = flat;
    if let Some((child, _)) = (kids.len() == 1).then(|| kids.pop()).flatten() {
        *n = child;
    }
}

fn first_leaf(n: &Node) -> u32 {
    match n {
        Node::Leaf(id) => *id,
        Node::Group { kids, .. } => kids.first().map_or(u32::MAX, |k| first_leaf(&k.0)),
    }
}

fn insert(root: &mut Node, next_to: u32, id: u32, down: bool, before: bool) -> bool {
    let mut path = Vec::new();
    if !path_of(root, next_to, &mut path) {
        return false;
    }
    if let Some((&k, parent)) = path.split_last() {
        if let Node::Group { down: d, kids } = node_mut(root, parent) {
            if *d == down {
                let half = kids[k].1 / 2.0;
                kids[k].1 = half;
                kids.insert(if before { k } else { k + 1 }, (Node::Leaf(id), half));
                return true;
            }
        }
    }
    let leaf = node_mut(root, &path);
    let mut kids = vec![(Node::Leaf(next_to), 1.0), (Node::Leaf(id), 1.0)];
    if before {
        kids.reverse();
    }
    *leaf = Node::Group { down, kids };
    true
}

fn insert_between(root: &mut Node, left: u32, right: u32, id: u32) -> bool {
    let (mut a, mut b) = (Vec::new(), Vec::new());
    if !path_of(root, left, &mut a) || !path_of(root, right, &mut b) {
        return false;
    }
    let common = a.iter().zip(&b).take_while(|(p, q)| p == q).count();
    let (Some(&k), Some(&j)) = (a.get(common), b.get(common)) else { return false };
    match node_mut(root, &a[..common]) {
        Node::Group { down: false, kids } if j == k + 1 => {
            let (wa, wb) = (kids[k].1, kids[j].1);
            kids[k].1 = wa * 2.0 / 3.0;
            kids[j].1 = wb * 2.0 / 3.0;
            kids.insert(j, (Node::Leaf(id), (wa + wb) / 3.0));
            true
        }
        _ => false,
    }
}

fn attach(root: &mut Node, dock: Dock, id: u32) -> bool {
    match dock {
        Dock::Into(p) => path_of(root, p, &mut Vec::new()),
        Dock::Split { panel, down, before } => insert(root, panel, id, down, before),
        Dock::Window { before } => {
            add_column(root, id, before);
            true
        }
        Dock::Between { left, right } => insert_between(root, left, right, id),
    }
}

fn rename(n: &mut Node, from: u32, to: u32) {
    match n {
        Node::Leaf(id) if *id == from => *id = to,
        Node::Leaf(_) => {}
        Node::Group { kids, .. } => kids.iter_mut().for_each(|(k, _)| rename(k, from, to)),
    }
}

fn same_shape(a: &Node, b: &Node) -> bool {
    match (a, b) {
        (Node::Leaf(x), Node::Leaf(y)) => x == y,
        (Node::Group { down: d, kids: k }, Node::Group { down: e, kids: l }) => d == e && k.len() == l.len() && k.iter().zip(l).all(|(p, q)| same_shape(&p.0, &q.0)),
        _ => false,
    }
}

fn add_column(root: &mut Node, id: u32, before: bool) {
    let old = std::mem::replace(root, Node::Leaf(id));
    let total = match &old {
        Node::Group { down: false, kids } => kids.iter().map(|k| k.1).sum::<f32>(),
        _ => 1.0,
    };
    let mut kids = vec![(old, total), (Node::Leaf(id), total / 2.0)];
    if before {
        kids.reverse();
    }
    *root = Node::Group { down: false, kids };
    normalize(root);
}

fn remove(root: &mut Node, id: u32) {
    let mut path = Vec::new();
    if !path_of(root, id, &mut path) {
        return;
    }
    if let Some((&k, parent)) = path.split_last() {
        if let Node::Group { kids, .. } = node_mut(root, parent) {
            kids.remove(k);
        }
    }
    normalize(root);
}

fn even(n: &mut Node, deep: bool) {
    if let Node::Group { kids, .. } = n {
        for (k, w) in kids.iter_mut() {
            *w = 1.0;
            if deep {
                even(k, true);
            }
        }
    }
}

fn min_len(n: &Node, down: bool, m: f32, gap: f32) -> f32 {
    match n {
        Node::Leaf(_) => m,
        Node::Group { down: d, kids } if *d == down => kids.iter().map(|(k, _)| min_len(k, down, m, gap)).sum::<f32>() + gap * (kids.len() - 1) as f32,
        Node::Group { kids, .. } => kids.iter().map(|(k, _)| min_len(k, down, m, gap)).fold(0.0, f32::max),
    }
}

type PanelRects = smallvec::SmallVec<[(u32, Rect); 4]>;

fn place(n: &Node, r: Rect, gap: f32, path: &mut Vec<usize>, rects: &mut PanelRects, seps: &mut Vec<Sep>) {
    let Node::Group { down, kids } = n else {
        if let Node::Leaf(id) = n {
            rects.push((*id, r));
        }
        return;
    };
    let len = if *down { r.h } else { r.w };
    let room = (len - gap * (kids.len() - 1) as f32).max(0.0);
    let total: f32 = kids.iter().map(|k| k.1).sum::<f32>().max(f32::EPSILON);
    let (mut at, mut acc) = (0.0, 0.0);
    let mut spans = Vec::with_capacity(kids.len());
    for (k, (_, w)) in kids.iter().enumerate() {
        acc += w;
        let end = if k + 1 == kids.len() { room } else { (room * acc / total).round() };
        let off = at + gap * k as f32;
        spans.push(if *down { Rect::new(r.x, r.y + off, r.w, end - at) } else { Rect::new(r.x + off, r.y, end - at, r.h) });
        at = end;
    }
    for (k, (kid, _)) in kids.iter().enumerate() {
        let kr = spans[k];
        path.push(k);
        place(kid, kr, gap, path, rects, seps);
        path.pop();
        if let Some((&next, (after, _))) = spans.get(k + 1).zip(kids.get(k + 1)) {
            let rect = if *down { Rect::new(r.x, kr.bottom(), r.w, gap) } else { Rect::new(kr.right(), r.y, gap, r.h) };
            let mut left = Vec::new();
            leaves(kid, &mut left);
            let leaves = [left.last().copied().unwrap_or(u32::MAX), first_leaf(after)];
            seps.push(Sep { rect, down: *down, path: path.clone(), at: k, room, sides: [kr, next], leaves });
        }
    }
}

fn node_of(s: &Shape, next: &mut u32) -> Node {
    match s {
        Shape::Leaf { .. } => {
            *next += 1;
            Node::Leaf(*next - 1)
        }
        Shape::Group { down, kids } => Node::Group { down: *down, kids: kids.iter().map(|(k, w)| (node_of(k, next), if w.is_finite() && *w > 0.0 { *w } else { 1.0 })).collect() },
    }
}

fn sizes(s: &Shape, out: &mut Vec<(usize, usize)>) {
    match s {
        Shape::Leaf { tabs, cur } => out.push((*tabs as usize, *cur as usize)),
        Shape::Group { kids, .. } => kids.iter().for_each(|(k, _)| sizes(k, out)),
    }
}

fn event_tab(ev: &ProviderEvent) -> Option<TabId> {
    match ev {
        ProviderEvent::NetworkDiscovery { tab, .. } => Some(*tab),
        ProviderEvent::Changes { tab, .. }
        | ProviderEvent::Rescan { tab, .. }
        | ProviderEvent::DirSize { tab, .. }
        | ProviderEvent::DirSizeBatch { tab, .. }
        | ProviderEvent::SizesSkipped { tab, .. }
        | ProviderEvent::OpDone { tab, .. }
        | ProviderEvent::MountAsk { tab, .. }
        | ProviderEvent::Navigate { tab, .. }
        | ProviderEvent::SavedServerConnected { tab, .. }
        | ProviderEvent::NetworkConnected { tab, .. }
        | ProviderEvent::Reveal { tab, .. }
        | ProviderEvent::Status { tab, .. }
        | ProviderEvent::OpNotice { tab, .. }
        | ProviderEvent::Unwatched { tab, .. }
        | ProviderEvent::Denied { tab, .. } => Some(*tab),
        _ => None,
    }
}

impl App {
    pub fn panel_count(&self) -> usize {
        self.tabs.panels.list.len()
    }

    pub fn parked_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.panels.list.iter().filter(|p| p.id != self.tabs.panels.here).filter_map(|p| p.tabs.get(p.cur))
    }

    pub fn parked_rows(&self) -> impl Iterator<Item = (u64, u32, u32)> + '_ {
        self.tabs.panels.list.iter().filter_map(|p| p.rows)
    }

    pub(super) fn status_slide(&mut self, to: f32) -> f32 {
        let (id, now, animate) = (self.tabs.panels.here, self.clock(), self.animations);
        let slides = &mut self.tabs.panels.status;
        let k = slides.iter().position(|e| e.0 == id).unwrap_or_else(|| {
            slides.push((id, super::widgets::Tween::at(to)));
            slides.len() - 1
        });
        let moving = slides[k].1.aim(to, animate, now, SPLIT);
        let h = slides[k].1.value(now, SPLIT).round();
        self.motion |= moving;
        h
    }

    pub(super) fn status_face(&self) -> Rect {
        let r = self.layout.status;
        Rect::new(r.x, r.y, r.w, if r.h > 0.0 { self.s(super::STATUS_H) } else { 0.0 })
    }

    fn slot(&self, id: u32) -> Option<usize> {
        self.tabs.panels.list.iter().position(|p| p.id == id)
    }

    fn swap_slot(&mut self, i: usize) {
        let p = &mut self.tabs.panels.list[i];
        std::mem::swap(&mut self.tabs.items, &mut p.tabs);
        std::mem::swap(&mut self.tabs.cur, &mut p.cur);
        std::mem::swap(&mut self.layout, &mut p.layout);
        std::mem::swap(&mut self.nav.filter, &mut p.filter);
        std::mem::swap(&mut self.nav.home, &mut p.home);
        std::mem::swap(&mut self.details.checks, &mut p.checks);
        std::mem::swap(&mut self.addr.shift, &mut p.crumb_shift.0);
        std::mem::swap(&mut self.addr.shift_for, &mut p.crumb_shift.1);
    }

    fn enter(&mut self, id: u32) {
        let (Some(a), Some(b)) = (self.slot(self.tabs.panels.here), self.slot(id)) else { return };
        if a != b {
            self.swap_slot(a);
            self.swap_slot(b);
            self.tabs.panels.here = id;
        }
    }

    pub(super) fn visit<R>(&mut self, id: u32, f: impl FnOnce(&mut App) -> R) -> R {
        let back = self.tabs.panels.here;
        if id == back {
            return f(self);
        }
        let (mark, saved) = (self.effects.len(), (self.focus, self.hover, self.pressed));
        self.enter(id);
        let r = f(self);
        self.enter(back);
        (self.focus, self.hover, self.pressed) = saved;
        let tail: Vec<Effect> = self.effects.drain(mark.min(self.effects.len())..).collect();
        let retitle = tail.iter().any(|e| matches!(e, Effect::Title(_)));
        self.effects.extend(tail.into_iter().filter(|e| !matches!(e, Effect::Title(_))));
        if retitle && self.tabs.panels.here == self.tabs.panels.active {
            self.effects.push(Effect::Title(self.window_title()));
        }
        r
    }

    pub(super) fn parked_ids(&self) -> Vec<u32> {
        self.tabs.panels.list.iter().map(|p| p.id).filter(|&id| id != self.tabs.panels.here).collect()
    }

    pub(super) fn order(&self) -> Vec<u32> {
        let mut out = Vec::new();
        leaves(&self.tabs.panels.root, &mut out);
        out
    }

    pub(super) fn each_pane(&mut self, f: impl Fn(&mut App, usize)) {
        for k in 0..self.tabs.items.len() {
            f(self, k);
        }
        for id in self.parked_ids() {
            self.visit(id, |a| (0..a.tabs.items.len()).for_each(|k| f(a, k)));
        }
    }

    pub(super) fn parked_of(&self, tab: TabId) -> Option<u32> {
        self.tabs.panels.list.iter().find(|p| p.id != self.tabs.panels.here && p.tabs.iter().any(|t| t.id == tab)).map(|p| p.id)
    }

    pub(super) fn parked_of_event(&self, ev: &ProviderEvent) -> Option<u32> {
        event_tab(ev).and_then(|id| self.parked_of(id))
    }

    pub(super) fn poll_parked(&mut self) -> bool {
        self.parked_ids().into_iter().fold(false, |v, id| self.visit(id, |a| a.poll_here()) | v)
    }

    pub(super) fn wake_panels(&mut self) {
        if self.tabs.panels.here != self.tabs.panels.active {
            return;
        }
        let asleep: Vec<u32> = self.tabs.panels.list.iter().filter(|p| p.id != self.tabs.panels.here && p.tabs.get(p.cur).is_some_and(|t| t.gen == 0)).map(|p| p.id).collect();
        for id in asleep {
            self.visit(id, |a| a.load_tab(a.tabs.cur, None, Instant::now()));
        }
    }

    pub(super) fn step_split(&mut self, now: Instant) -> bool {
        if self.tabs.panels.growing.is_some_and(|(_, since)| now.saturating_duration_since(since) >= SPLIT) {
            self.tabs.panels.growing = None;
        }
        if self.tabs.panels.closing.as_ref().is_some_and(|c| now.saturating_duration_since(c.2) >= SPLIT) {
            self.tabs.panels.closing = None;
        }
        self.tabs.panels.growing.is_some() || self.tabs.panels.closing.is_some()
    }

    pub(super) fn step_parked(&mut self, dt: f32) -> bool {
        if self.search.active {
            return false;
        }
        self.parked_ids().into_iter().fold(false, |v, id| self.visit(id, |a| a.scroll_step(dt)) | v)
    }

    pub(super) fn fit_parked<B: TextBackend>(&mut self, g: &mut Gfx<B>, arena: &Bump) {
        if !self.search.active {
            for id in self.parked_ids() {
                self.visit(id, |a| a.fit_columns(g, arena));
            }
        }
    }

    pub(super) fn activate_panel(&mut self, id: u32) {
        if id == self.tabs.panels.active || self.tabs.panels.here != self.tabs.panels.active || self.slot(id).is_none() {
            return;
        }
        self.enter(id);
        self.tabs.panels.active = id;
        self.panel_changed();
    }

    fn panel_changed(&mut self) {
        if matches!(self.drag, Drag::PanelSep { .. }) {
            self.drag = Drag::None;
        }
        self.end_marquee();
        self.end_autoscroll();
        self.hover = Hit::None;
        self.tabs.panels.hover = None;
        self.after_tab_change();
        self.layout();
    }

    pub(super) fn layout_panels(&mut self) {
        if !self.animations {
            self.tabs.panels.growing = None;
            self.tabs.panels.closing = None;
        }
        let (w, h) = self.size;
        let top = self.s(TAB_H);
        let side = self.sidebar_width();
        let (cw, bw, pad) = (self.s(CAPTION_W), self.s(BUTTON_W), self.s(4.0));
        let system_title = self.system_title;
        let p = &mut self.tabs.panels;
        p.caption.fill(Rect::default());
        let mut seen = [system_title; 3];
        let (mut left, mut right) = (0.0, 0.0);
        for (side, buttons) in [(false, &p.buttons.left), (true, &p.buttons.right)] {
            let buttons: smallvec::SmallVec<[_; 3]> = buttons.iter().copied().filter(|b| !std::mem::replace(&mut seen[b.index()], true)).collect();
            let count = buttons.len();
            let mut x = if side { w - count as f32 * cw } else { 0.0 };
            for button in buttons {
                let k = button.index();
                p.caption[k] = Rect::new(x, 0.0, cw, top);
                x += cw;
            }
            if side {
                right = count as f32 * cw;
            } else {
                left = x;
            }
        }
        let above = side - left >= 2.0 * bw + 3.0 * pad;
        p.menu = Rect::new(left + pad, pad, bw, top - 2.0 * pad);
        p.quick = Rect::new(if above { side - bw - pad } else { p.menu.right() + pad / 2.0 }, pad, bw, top - 2.0 * pad);
        p.left = side;
        p.inset = if above { 0.0 } else { (p.quick.right() + pad - side).max(0.0) };
        p.right = w - right;
        self.layout_nav(top, h);
        let area = Rect::new(side, 0.0, (w - side).max(0.0), h);
        let mut rects = PanelRects::new();
        let mut seps = std::mem::take(&mut self.tabs.panels.seps);
        seps.clear();
        if self.search.active {
            rects.push((self.tabs.panels.active, area));
        } else {
            let now = self.last_frame.unwrap_or_else(Instant::now);
            let panels = &self.tabs.panels;
            let animated = match (&panels.closing, panels.growing) {
                (Some((before, id, since)), _) => Some(grown(before, *id, 1.0 - super::widgets::eased(*since, now, SPLIT))),
                (None, Some((id, since))) => Some(grown(&panels.root, id, super::widgets::eased(since, now, SPLIT).max(0.02))),
                (None, None) => None,
            };
            place(animated.as_ref().unwrap_or(&panels.root), area, self.s(1.0).max(1.0), &mut Vec::new(), &mut rects, &mut seps);
        }
        self.tabs.panels.seps = seps;
        for p in &mut self.tabs.panels.list {
            p.rect = rects.iter().find(|r| r.0 == p.id).map_or(Rect::default(), |r| r.1);
        }
        for id in self.parked_ids() {
            if let Some(r) = rects.iter().find(|r| r.0 == id).map(|r| r.1) {
                self.visit(id, |a| a.layout_panel(r));
            }
        }
        let r = self.panel_rect();
        self.layout_panel(r);
    }

    pub(super) fn panel_rect(&self) -> Rect {
        self.slot(self.tabs.panels.here).map_or(Rect::default(), |i| self.tabs.panels.list[i].rect)
    }

    pub(super) fn panel_edges(&self, r: Rect) -> (f32, f32) {
        let top = r.y <= 0.5;
        let end = if top { r.right().min(self.tabs.panels.right).max(r.x) } else { r.right() };
        let start = if top { (self.tabs.panels.left + self.tabs.panels.inset).max(r.x).min(end) } else { r.x };
        (end, start - r.x)
    }

    pub(super) fn chrome_hit(&self, x: f32, y: f32) -> Option<Hit> {
        let p = &self.tabs.panels;
        if let Some(i) = p.caption.iter().position(|r| r.contains(x, y)) {
            return Some(Hit::Caption(i));
        }
        if p.menu.contains(x, y) {
            return Some(Hit::Menu);
        }
        if p.quick.contains(x, y) {
            return Some(Hit::QuickToggle);
        }
        None
    }

    pub(super) fn caption_hit(&self, x: f32, y: f32) -> Hit {
        self.tabs.panels.caption.iter().position(|r| r.contains(x, y)).map_or(Hit::None, Hit::Caption)
    }

    pub(super) fn in_title(&self, y: f32) -> bool {
        (0.0..self.s(TAB_H)).contains(&y)
    }

    pub(super) fn sep_hit(&self, x: f32, y: f32) -> Option<Hit> {
        if self.tabs.panels.closing.is_some() {
            return None;
        }
        let grip = self.s(GRIP);
        self.tabs.panels.seps.iter().position(|s| s.rect.inset(-grip, -grip).contains(x, y)).map(Hit::PanelSep)
    }

    pub(super) fn sep_cursor(&self, k: usize) -> CursorIcon {
        if self.tabs.panels.seps.get(k).is_some_and(|s| s.down) {
            CursorIcon::ResizeVertical
        } else {
            CursorIcon::ResizeHorizontal
        }
    }

    pub(super) fn parked_row_hit(&self, x: f32, y: f32) -> Option<(u32, Hit)> {
        self.tabs.panels.list.iter().filter(|p| p.id != self.tabs.panels.here && p.rect.contains(x, y) && p.layout.title.contains(x, y)).map(|p| (p.id, row_hit(&p.layout, x, y))).find(|h| h.1 != Hit::None)
    }

    pub(super) fn parked_hover(&mut self, x: f32, y: f32) {
        let h = if self.drag == Drag::None { self.parked_row_hit(x, y) } else { None };
        if h != self.tabs.panels.hover {
            self.tabs.panels.hover = h;
            self.dirty = true;
        }
    }

    pub(super) fn panel_at(&self, x: f32, y: f32) -> Option<u32> {
        self.tabs.panels.list.iter().find(|p| p.rect.contains(x, y)).map(|p| p.id)
    }

    pub(super) fn panel_press(&mut self, x: f32, y: f32) {
        if self.is_renaming() || self.hit(x, y) != Hit::None {
            return;
        }
        if let Some(id) = self.panel_at(x, y).filter(|&id| id != self.tabs.panels.active) {
            self.activate_panel(id);
        }
    }

    pub(super) fn drag_panel(&mut self, ev: &DragEvent) {
        if let DragEvent::Enter { x, y, .. } | DragEvent::Over { x, y, .. } | DragEvent::Drop { x, y, .. } = ev {
            self.panel_press(*x, *y);
        }
    }

    pub(super) fn panel_wheel(&mut self, ev: &Event, dy: f32, now: Instant) -> bool {
        let Some((x, y)) = self.pointer_position else { return false };
        if self.nav.palette.is_some() || self.dialogs.modal() || self.tabs.panels.here != self.tabs.panels.active {
            return false;
        }
        let Some(id) = self.panel_at(x, y) else { return false };
        let upright = matches!(ev, Event::Wheel { dx, .. } if *dx == 0.0);
        if upright && self.mods.shift && !self.mods.ctrl && !self.mods.alt && self.tabs.panels.list.len() > 1 && !matches!(self.hover, Hit::Preview(_)) {
            return self.wheel_sep(id, dy);
        }
        if id == self.tabs.panels.active || self.hit(x, y) != Hit::None {
            return false;
        }
        let hover = self.hover;
        self.visit(id, |a| {
            a.hover = a.hit(x, y);
            a.on_event(ev, now);
        });
        self.hover = hover;
        true
    }

    fn wheel_sep(&mut self, id: u32, dy: f32) -> bool {
        let mut path = Vec::new();
        if !path_of(&self.tabs.panels.root, id, &mut path) {
            return false;
        }
        let Some((&k, parent)) = path.split_last() else { return false };
        let n = match node_mut(&mut self.tabs.panels.root, parent) {
            Node::Group { kids, .. } => kids.len(),
            Node::Leaf(_) => return false,
        };
        let at = if k + 1 < n { k } else { k.saturating_sub(1) };
        if let Some(s) = self.tabs.panels.seps.iter().position(|s| s.path == parent && s.at == at) {
            let first = self.sep_first(s);
            self.set_sep(s, first - dy * self.s(WHEEL_STEP));
        }
        true
    }

    fn sep_weights(&mut self, k: usize) -> Option<(&mut Kids, usize, f32, bool)> {
        if self.tabs.panels.closing.is_some() {
            return None;
        }
        let s = self.tabs.panels.seps.get(k)?.clone();
        match node_mut(&mut self.tabs.panels.root, &s.path) {
            Node::Group { kids, .. } if s.at + 1 < kids.len() => Some((kids, s.at, s.room, s.down)),
            _ => None,
        }
    }

    pub(super) fn sep_first(&mut self, k: usize) -> f32 {
        let Some((kids, at, room, _)) = self.sep_weights(k) else { return 0.0 };
        let total: f32 = kids.iter().map(|k| k.1).sum::<f32>().max(f32::EPSILON);
        room * kids[at].1 / total
    }

    pub(super) fn set_sep(&mut self, k: usize, first: f32) {
        let (m, gap) = (self.s(MIN), self.s(1.0).max(1.0));
        let Some((kids, at, room, down)) = self.sep_weights(k) else { return };
        let total: f32 = kids.iter().map(|k| k.1).sum::<f32>().max(f32::EPSILON);
        let pair_w = kids[at].1 + kids[at + 1].1;
        let pair = room * pair_w / total;
        let (lo, hi) = (min_len(&kids[at].0, down, m, gap), pair - min_len(&kids[at + 1].0, down, m, gap));
        if lo > hi || pair <= 0.0 {
            return;
        }
        kids[at].1 = pair_w * first.clamp(lo, hi) / pair;
        kids[at + 1].1 = pair_w - kids[at].1;
        self.tabs.strip.rev += 1;
        self.layout();
        self.dirty = true;
    }

    pub(super) fn press_sep(&mut self, k: usize, x: f32, y: f32, clicks: u8) {
        let first = self.sep_first(k);
        if clicks >= 2 {
            let pair = self.sep_weights(k).map_or(0.0, |(kids, at, room, _)| room * (kids[at].1 + kids[at + 1].1) / kids.iter().map(|k| k.1).sum::<f32>().max(f32::EPSILON));
            return self.set_sep(k, pair / 2.0);
        }
        let down = self.tabs.panels.seps.get(k).is_some_and(|s| s.down);
        self.drag = Drag::PanelSep { sep: k, start: if down { y } else { x }, first };
    }

    pub(super) fn drag_sep(&mut self, k: usize, x: f32, y: f32, start: f32, first: f32) {
        let down = self.tabs.panels.seps.get(k).is_some_and(|s| s.down);
        self.set_sep(k, first + if down { y } else { x } - start);
    }

    fn new_panel(&mut self, down: bool, mut folder: Location, now: Instant) {
        if self.search.active {
            self.close_search();
        }
        folder.canonicalize(&self.nav.sidebar.places.wsl);
        let t = self.tab();
        let mut tab = Tab::new(self.tabs.next_tab, folder, ViewSpec { show_hidden: t.view_spec.show_hidden, ..ViewSpec::default() });
        tab.set_folder_view(t.folder_view());
        self.tabs.next_tab += 1;
        let id = self.tabs.panels.next;
        self.tabs.panels.next += 1;
        self.tabs.panels.list.push(Panel { id, tabs: vec![tab], ..Default::default() });
        insert(&mut self.tabs.panels.root, self.tabs.panels.active, id, down, false);
        self.tabs.panels.growing = self.animations.then(|| (id, Instant::now()));
        self.tabs.panels.closing = None;
        self.tabs.strip.rev += 1;
        self.activate_panel(id);
        if self.tab().gen == 0 {
            self.load_tab(self.tabs.cur, None, now);
        }
    }

    pub(super) fn junctions(&self) -> Vec<super::dock::Junction> {
        self.tabs.panels.seps.iter().filter(|s| !s.down).map(|s| super::dock::Junction { line: s.rect, before: s.sides[0], after: s.sides[1], left: s.leaves[0], right: s.leaves[1] }).collect()
    }

    pub(super) fn dock_moves(&self, dock: Dock, copy: bool) -> bool {
        let src = self.tabs.panels.here;
        let new = self.tabs.panels.next;
        let mut after = self.tabs.panels.root.clone();
        if src != self.tabs.panels.active || !attach(&mut after, dock, new) {
            return false;
        }
        match dock {
            _ if copy => true,
            Dock::Into(p) => p != src,
            _ if self.tabs.items.len() > 1 => true,
            _ => {
                remove(&mut after, src);
                let mut before = self.tabs.panels.root.clone();
                rename(&mut before, src, new);
                !same_shape(&before, &after)
            }
        }
    }

    pub(super) fn dock_tab(&mut self, dock: Dock, copy: bool, now: Instant) {
        if !self.dock_moves(dock, copy) {
            return;
        }
        let src = self.tabs.panels.here;
        let alone = self.tabs.items.len() == 1;
        let tab = if copy {
            let t = self.tab();
            let loc = t.location().clone();
            let mut tab = Tab::new(self.tabs.next_tab, loc.clone(), t.view_spec);
            tab.set_folder_view(t.folder_view());
            tab.crumbs = loc.crumbs();
            self.tabs.next_tab += 1;
            tab
        } else {
            let tab = self.tabs.items.remove(self.tabs.cur);
            if !alone {
                self.tabs.cur = self.tabs.cur.min(self.tabs.items.len() - 1);
                self.after_tab_change();
            }
            tab
        };
        let id = match dock {
            Dock::Into(p) => p,
            _ => {
                let id = self.tabs.panels.next;
                self.tabs.panels.next += 1;
                self.tabs.panels.list.push(Panel { id, ..Default::default() });
                attach(&mut self.tabs.panels.root, dock, id);
                self.tabs.panels.closing = None;
                id
            }
        };
        if id == src {
            self.tabs.items.push(tab);
            self.tabs.cur = self.tabs.items.len() - 1;
        } else if let Some(i) = self.slot(id) {
            let p = &mut self.tabs.panels.list[i];
            p.tabs.push(tab);
            p.cur = p.tabs.len() - 1;
            self.enter(id);
            self.tabs.panels.active = id;
        }
        if !copy && alone {
            self.tabs.panels.list.retain(|p| p.id != src);
            remove(&mut self.tabs.panels.root, src);
        }
        self.tabs.strip.rev += 1;
        self.panel_changed();
        if self.tab().gen == 0 {
            self.load_tab(self.tabs.cur, None, now);
        }
    }

    fn split_here(&mut self, down: bool, now: Instant) {
        let folder = self.current_location().clone();
        self.new_panel(down, folder, now);
    }

    fn open_in_split(&mut self, down: bool, now: Instant) {
        let mut folders = self.selected_folders();
        if folders.is_empty() {
            folders.push(self.current_location().clone());
        }
        for f in folders.into_iter().take(MAX_OPEN) {
            self.new_panel(down, f, now);
        }
    }

    pub(super) fn open_in_panel(&mut self, loc: Location, down: bool, now: Instant) {
        self.new_panel(down, loc, now);
    }

    pub(super) fn close_panel(&mut self) {
        if self.tabs.panels.list.len() == 1 {
            self.tabs.closing_all = true;
            return self.effects.push(Effect::Window(WindowCmd::Close));
        }
        let gone = self.tabs.panels.active;
        let order = self.order();
        let pos = order.iter().position(|&id| id == gone).unwrap_or(0);
        let next = order[if pos > 0 { pos - 1 } else { 1 }];
        for mut t in std::mem::take(&mut self.tabs.items) {
            t.shutdown(&mut self.effects);
            self.remember_closed(t);
        }
        self.enter(next);
        self.tabs.panels.active = next;
        self.tabs.panels.list.retain(|p| p.id != gone);
        self.tabs.panels.growing = None;
        self.tabs.panels.closing = self.animations.then(|| (self.tabs.panels.root.clone(), gone, Instant::now()));
        remove(&mut self.tabs.panels.root, gone);
        self.tabs.strip.rev += 1;
        self.panel_changed();
    }

    fn cycle_panel(&mut self, back: bool) {
        let order = self.order();
        let n = order.len();
        let at = order.iter().position(|&id| id == self.tabs.panels.active).unwrap_or(0);
        self.activate_panel(order[if back { (at + n - 1) % n } else { (at + 1) % n }]);
    }

    fn select_toward(&mut self, down: bool, forward: bool) {
        let me = self.panel_rect();
        let span = |a: f32, b: f32, c: f32, d: f32| b.min(d) - a.max(c);
        let best = self
            .tabs
            .panels
            .list
            .iter()
            .filter(|p| p.id != self.tabs.panels.active && p.rect.w > 0.0)
            .filter_map(|p| {
                let r = p.rect;
                let (gap, overlap) = match (down, forward) {
                    (false, false) => (me.x - r.right(), span(me.y, me.bottom(), r.y, r.bottom())),
                    (false, true) => (r.x - me.right(), span(me.y, me.bottom(), r.y, r.bottom())),
                    (true, false) => (me.y - r.bottom(), span(me.x, me.right(), r.x, r.right())),
                    (true, true) => (r.y - me.bottom(), span(me.x, me.right(), r.x, r.right())),
                };
                (gap >= -2.0 && overlap > 0.0).then_some((gap, -overlap, p.id))
            })
            .min_by(|a, b| (a.0, a.1).partial_cmp(&(b.0, b.1)).unwrap_or(std::cmp::Ordering::Equal));
        if let Some((_, _, id)) = best {
            self.activate_panel(id);
        }
    }

    fn even_panels(&mut self, all: bool) {
        if all {
            even(&mut self.tabs.panels.root, true);
        } else {
            let mut path = Vec::new();
            if path_of(&self.tabs.panels.root, self.tabs.panels.active, &mut path) {
                path.pop();
                even(node_mut(&mut self.tabs.panels.root, &path), false);
            }
        }
        self.tabs.strip.rev += 1;
        self.layout();
        self.dirty = true;
    }

    pub(super) fn run_panel(&mut self, id: &str, now: Instant) {
        match id {
            "panel.split_right" => self.split_here(false, now),
            "panel.split_bottom" => self.split_here(true, now),
            "panel.open_right" => self.open_in_split(false, now),
            "panel.open_bottom" => self.open_in_split(true, now),
            "panel.next" if !self.is_renaming() => self.cycle_panel(false),
            "panel.previous" if !self.is_renaming() => self.cycle_panel(true),
            "panel.left" => self.select_toward(false, false),
            "panel.right" => self.select_toward(false, true),
            "panel.above" => self.select_toward(true, false),
            "panel.below" => self.select_toward(true, true),
            "panel.even_siblings" => self.even_panels(false),
            "panel.even_all" => self.even_panels(true),
            _ => {}
        }
    }

    pub(super) fn panel_available(&self, id: &str) -> bool {
        matches!(id, "panel.split_right" | "panel.split_bottom" | "panel.open_right" | "panel.open_bottom") || self.tabs.panels.list.len() > 1
    }

    pub(super) fn cycles_panels(&self) -> bool {
        self.focus == Focus::List && self.tabs.panels.list.len() > 1 && !self.is_renaming()
    }

    fn panel_tabs(&self, id: u32) -> (&[Tab], usize) {
        match self.slot(id) {
            Some(i) if id != self.tabs.panels.here => (&self.tabs.panels.list[i].tabs, self.tabs.panels.list[i].cur),
            _ => (&self.tabs.items, self.tabs.cur),
        }
    }

    pub fn focus_folder(&mut self, folder: &Location) -> bool {
        if self.current_location() == folder {
            return true;
        }
        let pane = self.tabs.panels.here;
        let found = std::iter::once(pane).chain(self.parked_ids()).find_map(|id| self.panel_tabs(id).0.iter().position(|t| t.location() == folder).map(|tab| (id, tab)));
        if let Some((id, tab)) = found {
            self.activate_panel(id);
            self.select_tab(tab);
        }
        found.is_some()
    }

    fn shape(&self, n: &Node) -> Shape {
        match n {
            Node::Leaf(id) => {
                let (tabs, cur) = self.panel_tabs(*id);
                Shape::Leaf { tabs: tabs.len() as u32, cur: cur as u32 }
            }
            Node::Group { down, kids } => Shape::Group { down: *down, kids: kids.iter().map(|(k, w)| (self.shape(k), *w)).collect() },
        }
    }

    pub fn session(&self) -> super::WindowSession {
        if self.tabs.closing_all {
            return super::WindowSession::default();
        }
        let (mut tabs, mut trails, mut cur) = (Vec::new(), Vec::new(), 0);
        let order = self.order();
        for &id in &order {
            let (list, c) = self.panel_tabs(id);
            if id == self.tabs.panels.active {
                cur = tabs.len() + c;
            }
            tabs.extend(list.iter().map(|t| t.location().clone()));
            trails.extend(list.iter().map(|t| t.trail.clone()));
        }
        let active = order.iter().position(|&id| id == self.tabs.panels.active).unwrap_or(0) as u32;
        let panels = (order.len() > 1).then(|| PanelsSession { root: self.shape(&self.tabs.panels.root), active });
        super::WindowSession { tabs, cur, trails, panels }
    }

    pub(super) fn reset_panels(&mut self, layout: &super::options::SavedLayout, now: Instant) {
        for mut t in std::mem::take(&mut self.tabs.items) {
            t.shutdown(&mut self.effects);
        }
        for p in &mut self.tabs.panels.list {
            for mut t in std::mem::take(&mut p.tabs) {
                t.shutdown(&mut self.effects);
            }
        }
        let id = self.tabs.panels.next;
        self.tabs.panels.list = vec![Panel { id, ..Default::default() }];
        self.tabs.panels.root = Node::Leaf(id);
        (self.tabs.panels.here, self.tabs.panels.active, self.tabs.panels.next) = (id, id, id + 1);
        self.tabs.panels.seps.clear();
        let (view, hidden) = (self.prefs.defaults, self.show_hidden);
        for loc in &layout.tabs {
            self.add_tab(super::Route { folder: loc.clone(), select: None }, view, hidden, now);
        }
        self.tabs.cur = layout.cur.min(self.tabs.items.len().saturating_sub(1));
        self.after_tab_change();
    }

    pub fn restore_panels(&mut self, s: &PanelsSession) {
        let mut counts = Vec::new();
        sizes(&s.root, &mut counts);
        if self.tabs.panels.list.len() != 1 || counts.len() < 2 || counts.iter().any(|c| c.0 == 0) || counts.iter().map(|c| c.0).sum::<usize>() != self.tabs.items.len() {
            return;
        }
        let base = self.tabs.panels.next;
        let mut rest = std::mem::take(&mut self.tabs.items).into_iter();
        self.tabs.panels.list = counts.iter().enumerate().map(|(k, &(n, cur))| Panel { id: base + k as u32, tabs: rest.by_ref().take(n).collect(), cur: cur.min(n - 1), ..Default::default() }).collect();
        let mut next = base;
        self.tabs.panels.root = node_of(&s.root, &mut next);
        normalize(&mut self.tabs.panels.root);
        self.tabs.panels.next = next;
        let active = base + (s.active as usize).min(counts.len() - 1) as u32;
        (self.tabs.panels.here, self.tabs.panels.active) = (active, active);
        if let Some(i) = self.slot(active) {
            self.swap_slot(i);
        }
        self.tabs.strip.rev += 1;
        self.after_tab_change();
        self.layout();
    }

    pub(super) fn item_pane_items(&self, m: &mut Menu) {
        m.action("panel.open_right", S::ActionsPanelOpenRight.t());
        m.action("panel.open_bottom", S::ActionsPanelOpenBottom.t());
    }

    pub(super) fn here_pane_items(&self, m: &mut Menu) {
        m.action("panel.split_right", S::ActionsPanelSplitRight.t());
        m.action("panel.split_bottom", S::ActionsPanelSplitBottom.t());
        m.separator();
    }

    pub(super) fn place_pane_items(&self, m: &mut Menu, loc: &Location) {
        m.place(S::ActionsPanelOpenRight.t(), PlaceCmd::Pane(loc.clone(), false), false);
        m.place(S::ActionsPanelOpenBottom.t(), PlaceCmd::Pane(loc.clone(), true), false);
    }

    pub(super) fn draw_panels<B: TextBackend>(&mut self, g: &mut Gfx<B>, arena: &Bump, palette: &Palette) {
        let files = *palette.area(Area::Files);
        let saved = (self.hover, self.pressed, self.drag, self.active, self.focus, self.ops.dropping.take());
        (self.drag, self.active, self.focus) = (Drag::None, false, Focus::List);
        for id in self.parked_ids() {
            let hover = self.tabs.panels.hover.filter(|h| h.0 == id).map_or(Hit::None, |h| h.1);
            let rows = self.visit(id, |a| {
                (a.hover, a.pressed) = (hover, Hit::None);
                let from = g.dl.instances.len();
                a.draw_body(g, arena, palette);
                let (r, top) = (a.panel_rect(), a.layout.toolbar.y);
                g.dl.rect(Rect::new(r.x, top, r.w, (r.bottom() - top).max(0.0)), files.bg.alpha(a.dim_alpha()));
                g.dl.confine(from, r);
                a.visible_rows()
            });
            if let Some(i) = self.slot(id) {
                self.tabs.panels.list[i].rows = Some(rows);
            }
        }
        (self.hover, self.pressed, self.drag, self.active, self.focus, self.ops.dropping) = saved;
        let from = g.dl.instances.len();
        self.draw_body(g, arena, palette);
        if self.tabs.panels.list.len() > 1 {
            g.dl.confine(from, self.panel_rect());
        }
        if let Some(i) = self.slot(self.tabs.panels.here) {
            self.tabs.panels.list[i].rows = None;
        }
        let th = &palette.base;
        for (k, s) in self.tabs.panels.seps.iter().enumerate() {
            let hot = self.hover == Hit::PanelSep(k) || matches!(self.drag, Drag::PanelSep { sep, .. } if sep == k);
            let w = if hot { self.s(2.0).max(1.0) } else { s.rect.w.min(s.rect.h).max(1.0) };
            let line = if s.down { Rect::new(s.rect.x, (s.rect.y + (s.rect.h - w) / 2.0).round(), s.rect.w, w) } else { Rect::new((s.rect.x + (s.rect.w - w) / 2.0).round(), s.rect.y, w, s.rect.h) };
            g.dl.rect(line, if hot { th.accent } else { th.separator });
        }
    }

    pub(super) fn clear_parked_rows(&mut self) {
        self.tabs.panels.list.iter_mut().for_each(|p| p.rows = None);
    }

    pub(super) fn draw_chrome<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let p = &self.tabs.panels;
        let (side, top) = (p.left, self.s(TAB_H));
        if side > 0.0 {
            g.dl.rect(Rect::new(0.0, 0.0, side, top), t.chrome);
        }
        let icons = self.icon_font(12.0);
        let palette_open = self.menu_open_from(Hit::Menu);
        let mut w = Paint::new(g, t, self.scale);
        for (r, glyph, hit, open) in [(p.menu, G_MENU, Hit::Menu, palette_open), (p.quick, G_QUICK, Hit::QuickToggle, false)] {
            w.icon_button(r, glyph, icons, self.button(hit, open, true), t.text_dim);
        }
        let caption_icons = self.icon_font(10.0);
        let max_glyph = if self.maximized { G_RESTORE } else { G_MAX };
        for (i, glyph) in [G_MIN, max_glyph, G_CLOSE].into_iter().enumerate() {
            let r = self.tabs.panels.caption[i];
            if r.w <= 0.0 {
                continue;
            }
            let idle = if self.active { t.text } else { t.text_dim };
            let lit = self.lit(Hit::Caption(i));
            let fill = if i == 2 { t.close_hover } else { t.teal };
            if lit > 0.0 {
                w.g.dl.rect(r, super::widgets::faded(fill, lit));
            }
            w.centered(r, glyph, caption_icons, crate::theme::mix(idle, crate::theme::ink_on(fill), lit));
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/panels.rs"]
mod tests;
