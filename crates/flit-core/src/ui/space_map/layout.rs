use super::*;
use std::collections::BinaryHeap;

const LIST_W: f32 = 300.0;
const LIST_MIN_W: f32 = 220.0;
const MAP_MIN_W: f32 = 260.0;
pub(super) const TOP_H: f32 = 64.0;
pub(super) const LEGEND_H: f32 = 22.0;
pub(super) const FOOT_H: f32 = 40.0;
pub(super) const TABS_H: f32 = 28.0;
pub(super) const TILE_HEAD: f32 = 18.0;
const ROW_H: f32 = 24.0;
const TALL_ROW_H: f32 = 40.0;
const BAR_W: f32 = 12.0;
const TILE_AREA: f32 = 48.0;
const FINE_AREA: f32 = 12.0;
const TILES: usize = 1600;
const FINE_TILES: usize = 4000;
const PER_FOLDER: usize = 1024;

pub(super) struct Tree<'a> {
    spans: Vec<(&'a [u32], usize)>,
    pub(super) len: usize,
}

impl Tree<'_> {
    pub(super) fn at(&self, mut pos: usize) -> Option<(u32, usize)> {
        for &(ids, depth) in &self.spans {
            if pos < ids.len() {
                return Some((ids[pos], depth));
            }
            pos -= ids.len();
        }
        None
    }

    pub(super) fn find(&self, id: u32) -> Option<usize> {
        let mut before = 0;
        for (ids, _) in &self.spans {
            if let Some(at) = ids.iter().position(|&n| n == id) {
                return Some(before + at);
            }
            before += ids.len();
        }
        None
    }
}

#[derive(Clone, Copy)]
pub(super) struct Tile {
    pub r: Rect,
    pub id: u32,
    pub end: u32,
    pub depth: u8,
    pub head: bool,
    pub open: bool,
    pub rest: Option<Totals>,
}

struct Open {
    area: f32,
    at: usize,
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Open {}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.area.total_cmp(&other.area).then(other.at.cmp(&self.at))
    }
}

fn split(items: &[(Tile, u64)], r: Rect, out: &mut Vec<Tile>) {
    if items.is_empty() || r.w < 2.0 || r.h < 2.0 {
        return;
    }
    if let [(tile, _)] = items {
        out.push(Tile { r, ..*tile });
        return;
    }
    let total = items.iter().map(|(_, n)| *n as f64).sum::<f64>();
    let mut mid = 1;
    let mut left = items[0].1 as f64;
    while mid + 1 < items.len() && left + items[mid].1 as f64 * 0.5 < total * 0.5 {
        left += items[mid].1 as f64;
        mid += 1;
    }
    let ratio = (left / total) as f32;
    let (a, b) = if r.w >= r.h {
        let w = (r.w * ratio).round();
        (Rect { w, ..r }, Rect { x: r.x + w, w: r.w - w, ..r })
    } else {
        let h = (r.h * ratio).round();
        (Rect { h, ..r }, Rect { y: r.y + h, h: r.h - h, ..r })
    };
    split(&items[..mid], a, out);
    split(&items[mid..], b, out);
}

impl Report {
    pub(super) fn tree(&self, root: u32, opened: u32) -> Tree<'_> {
        let path = self.trail(opened, root);
        let mut spans = Vec::new();
        let mut tails = Vec::new();
        let mut level = self.children(root);
        for (depth, id) in path.iter().enumerate() {
            let Some(at) = level.iter().position(|n| n == id) else { break };
            let (before, after) = level.split_at(at + 1);
            spans.push((before, depth));
            tails.push((after, depth));
            level = self.children(*id);
        }
        spans.push((level, tails.len()));
        spans.extend(tails.into_iter().rev());
        let len = spans.iter().map(|(ids, _)| ids.len()).sum();
        Tree { spans, len }
    }

    pub(super) fn tiles(&mut self, root: u32, canvas: Rect, sc: f32, fine: bool) -> Vec<Tile> {
        let (cap, least) = if fine { (FINE_TILES, FINE_AREA) } else { (TILES, TILE_AREA) };
        let mut out = Vec::new();
        let mut open = BinaryHeap::new();
        self.fill(root, canvas, 0, least * sc * sc, &mut out);
        let mut done = 0;
        loop {
            for (at, tile) in out.iter().enumerate().skip(done) {
                if tile.rest.is_none() && self.is_dir(tile.id) && tile.r.w >= 14.0 * sc && tile.r.h >= 14.0 * sc {
                    open.push(Open { area: tile.r.w * tile.r.h, at });
                }
            }
            done = out.len();
            let Some(next) = open.pop().filter(|_| out.len() < cap) else { return out };
            let tile = &mut out[next.at];
            tile.open = true;
            tile.head = tile.r.w >= 48.0 * sc && tile.r.h >= 44.0 * sc;
            let (pad, top) = ((3.0 * sc).round(), if tile.head { (TILE_HEAD * sc).round() } else { (3.0 * sc).round() });
            let inner = Rect::new(tile.r.x + pad, tile.r.y + top, tile.r.w - 2.0 * pad, tile.r.h - top - pad);
            let (end, depth) = (tile.end, tile.depth + 1);
            self.fill(end, inner, depth, least * sc * sc, &mut out);
        }
    }

    fn fill(&mut self, dir: u32, r: Rect, depth: u8, least: f32, out: &mut Vec<Tile>) {
        self.sort(dir);
        let whole = self.size(dir);
        if whole == 0 || r.w < 2.0 || r.h < 2.0 {
            return;
        }
        let min = whole as f64 * f64::from(least / (r.w * r.h));
        let mut rest = self.totals(dir);
        let mut items = Vec::new();
        for &id in self.children(dir).iter().take(PER_FOLDER) {
            let size = self.size(id);
            if size == 0 || (size as f64) < min {
                break;
            }
            items.push((Tile { r, id, end: id, depth, head: false, open: false, rest: None }, size));
            rest.cut(self.totals(id));
        }
        let hidden = self.children(dir).get(items.len()).copied().unwrap_or(0);
        for (tile, _) in &mut items {
            if self.is_dir(tile.id) {
                tile.end = self.chain(tile.id);
            }
        }
        if self.measure(rest) != 0 {
            items.push((Tile { r, id: dir, end: hidden, depth, head: false, open: false, rest: Some(rest) }, self.measure(rest)));
        }
        split(&items, r, out);
    }
}

impl Map {
    pub(super) fn rows_total(&self) -> usize {
        match self.view.side {
            Side::Tree => self.report.tree(self.view.root, self.view.opened).len,
            Side::Kinds => self.digest.kinds.len(),
            Side::Files => self.digest.top.len(),
        }
    }

    fn cursor(&self) -> Option<usize> {
        let v = &self.view;
        match v.side {
            Side::Tree => self.report.tree(v.root, v.opened).find(v.focus),
            Side::Kinds => Some(v.kind_at).filter(|&at| at < self.digest.kinds.len()),
            Side::Files => self.digest.top.iter().position(|&id| id == v.focus),
        }
    }

    pub(super) fn arrange(&mut self, area: Rect, sc: f32) {
        if self.view.area == area && self.view.scale == sc && !self.stale {
            return;
        }
        let began = std::time::Instant::now();
        self.stale = false;
        self.settle();
        let s = |v: f32| (v * sc).round();
        let body = Rect::new(area.x + s(8.0), area.y + s(TOP_H), (area.w - s(16.0)).max(0.0), (area.h - s(TOP_H + FOOT_H)).max(0.0));
        let wide = body.w >= s(LIST_MIN_W + MAP_MIN_W);
        let list_w = if wide { s(LIST_W).max((body.w * 0.3).round()).min(body.w - s(MAP_MIN_W)) } else { 0.0 };
        let v = &mut self.view;
        (v.area, v.scale) = (area, sc);
        v.tabs = Rect::new(body.x, body.y, list_w, if wide { s(TABS_H).min(body.h) } else { 0.0 });
        v.list = Rect::new(body.x, v.tabs.bottom(), list_w, (body.bottom() - v.tabs.bottom()).max(0.0));
        let map_x = if wide { v.list.right() + s(8.0) } else { body.x };
        v.canvas = Rect::new(map_x, body.y, body.right() - map_x, (body.h - s(LEGEND_H)).max(0.0));
        if self.digest_due && self.view.side != Side::Tree {
            self.digest = self.report.digest(self.view.root, self.view.only.filter(|_| self.view.side == Side::Files));
            self.digest_due = false;
        }
        let (canvas, root, fine) = (self.view.canvas, self.view.root, self.view.fine);
        self.view.tiles = self.report.tiles(root, canvas, sc, fine);
        for id in self.report.trail(self.view.opened, root).into_iter().chain([root]) {
            self.report.sort(id);
        }
        self.arrange_rows();
        self.pace = began.elapsed();
    }

    pub(super) fn arrange_rows(&mut self) {
        let sc = self.view.scale;
        let s = |v: f32| (v * sc).round();
        let (n, cursor) = (self.rows_total(), if self.view.reveal { self.cursor() } else { None });
        let v = &mut self.view;
        v.row_h = s(if v.side == Side::Tree { ROW_H } else { TALL_ROW_H });
        v.rows = (v.list.h / v.row_h).floor().max(0.0) as usize;
        let mut offset = v.offset.min(n.saturating_sub(v.rows));
        if let Some(at) = cursor.filter(|_| v.rows > 0) {
            offset = offset.min(at).max((at + 1).saturating_sub(v.rows));
        }
        (v.offset, v.reveal) = (offset, false);
        let scrolls = n > v.rows && v.rows > 0;
        v.track = if scrolls { Rect::new(v.list.right() - s(BAR_W), v.list.y, s(BAR_W), v.list.h) } else { Rect::default() };
        v.thumb = if scrolls {
            let h = (v.track.h * v.rows as f32 / n as f32).max(s(28.0)).min(v.track.h);
            Rect::new(v.track.x + s(2.0), v.track.y + (v.track.h - h) * offset as f32 / (n - v.rows) as f32, v.track.w - s(4.0), h)
        } else {
            Rect::default()
        };
        let width = v.list.w - v.track.w;
        let (list, row_h, shown) = (v.list, v.row_h, offset..(offset + v.rows).min(n));
        let spots: Vec<(Spot, usize)> = match self.view.side {
            Side::Tree => {
                let tree = self.report.tree(self.view.root, self.view.opened);
                shown.filter_map(|k| tree.at(k)).map(|(id, depth)| (Spot::Row(id), depth)).collect()
            }
            Side::Kinds => self.digest.kinds[shown].iter().map(|sum| (Spot::Kind(sum.kind), 0)).collect(),
            Side::Files => self.digest.top[shown].iter().map(|&id| (Spot::File(id), 0)).collect(),
        };
        self.view.shown = spots.into_iter().enumerate().map(|(k, (spot, depth))| (Rect::new(list.x, list.y + k as f32 * row_h, width, row_h), spot, depth)).collect();
    }

    pub(super) fn drag_thumb(&mut self, y: f32, grab: f32) {
        let v = &mut self.view;
        let room = (v.track.h - v.thumb.h).max(1.0);
        let at = ((y - grab - v.track.y) / room).clamp(0.0, 1.0);
        let n = self.rows_total();
        self.view.offset = (at * n.saturating_sub(self.view.rows) as f32).round() as usize;
        self.arrange_rows();
    }
}
