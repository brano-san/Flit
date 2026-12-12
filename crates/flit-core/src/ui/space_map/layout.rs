use super::*;

pub(super) struct Rows<'a> {
    spans: Vec<(&'a [u32], usize)>,
    pub(super) cursor: usize,
    pub(super) len: usize,
}

impl Rows<'_> {
    pub(super) fn at(&self, mut pos: usize) -> Option<(u32, usize)> {
        for &(ids, depth) in &self.spans {
            if pos < ids.len() {
                return Some((ids[pos], depth));
            }
            pos -= ids.len();
        }
        None
    }
}

impl Map {
    pub(super) fn tree(&self) -> Rows<'_> {
        self.report.tree(&self.view)
    }
}
impl Report {
    pub(super) fn tree<'a>(&'a self, v: &View) -> Rows<'a> {
        let mut path = Vec::new();
        let mut id = v.opened;
        while id != v.root {
            path.push(id);
            id = self.item(id).parent;
        }
        let mut spans = Vec::new();
        let mut tails = Vec::new();
        let mut level = self.children(v.root);
        for (depth, id) in path.iter().rev().enumerate() {
            let (before, after) = level.split_at(self.item(*id).rank as usize + 1);
            spans.push((before, depth));
            tails.push((after, depth));
            level = self.children(*id);
        }
        spans.push((level, path.len()));
        spans.extend(tails.into_iter().rev());
        let mut len = 0;
        let mut cursor = 0;
        if let Some(selected) = (v.selected != v.root).then_some(v.selected) {
            let rank = self.item(selected).rank;
            for &(ids, _) in &spans {
                if let Some(&first) = ids.first() {
                    let at = rank.saturating_sub(self.item(first).rank) as usize;
                    if ids.get(at) == Some(&selected) {
                        cursor = len + at;
                    }
                }
                len += ids.len();
            }
        }
        Rows { spans, len, cursor }
    }
}
impl Map {
    fn arrange(&mut self, area: Rect, sc: f32) {
        let s = |v: f32| (v * sc).round();
        let width = (area.w * 0.34).round().max(s(208.0)).min((area.w * 0.48).round());
        let panel = Rect { w: width, ..area };
        let canvas = Rect { x: panel.right() + s(8.0), w: (area.w - width - s(8.0)).max(1.0), ..area };
        let mut rects = Vec::new();
        let tree = self.tree();
        let (n, cursor) = if self.view.types { (self.report.ranking.len(), self.view.cursor) } else { (tree.len, tree.cursor) };
        let title = s(26.0);
        let line = s(if self.view.types { 42.0 } else { 24.0 });
        let rows = ((area.h - title) / line).floor().max(0.0) as usize;
        let mut offset = self.view.offset.min(n.saturating_sub(rows));
        if self.view.reveal && rows > 0 {
            offset = offset.min(cursor).max((cursor + 1).saturating_sub(rows));
        }
        if self.selected().is_some() {
            self.report.tiles(self.view.root, canvas, sc, 0, &mut rects);
            for (i, types) in [false, true].into_iter().enumerate() {
                rects.push((Rect::new(panel.x + i as f32 * width / 2.0, panel.y, width / 2.0, title), Target::Switch(types)));
            }
            for k in offset..(offset + rows).min(n) {
                let target = if self.view.types {
                    Target::Kind(self.report.ranking[k])
                } else if let Some((id, d)) = tree.at(k) {
                    Target::Row(id, d)
                } else {
                    break;
                };
                rects.push((Rect::new(panel.x, panel.y + title + (k - offset) as f32 * line, width, line), target));
            }
        }
        let v = &mut self.view;
        v.rects = rects;
        v.area = area;
        v.bar = if n > rows && rows > 0 {
            let track = area.h - title;
            let height = (track * rows as f32 / n as f32).max(s(10.0));
            let y = panel.y + title + (track - height) * offset as f32 / (n - rows) as f32;
            Some(Rect::new(panel.right() - s(3.0), y, s(3.0), height))
        } else {
            None
        };
        v.offset = offset;
        v.rows = rows;
        v.reveal = false;
    }
}

impl Report {
    fn tiles(&self, dir: u32, r: Rect, sc: f32, depth: usize, out: &mut Vec<(Rect, Target)>) {
        let mut rest = self.item(dir).bytes;
        if rest == 0 || depth >= 7 || out.len() >= 768 {
            return;
        }
        let min = rest as f64 * (64.0 * sc * sc / (r.w * r.h).max(1.0)) as f64;
        let mut items = Vec::new();
        for &id in self.children(dir).iter().take(512) {
            let bytes = self.item(id).bytes;
            if bytes == 0 || (bytes as f64) < min {
                break;
            }
            items.push((Target::Tile(id), bytes));
            rest = rest.saturating_sub(bytes);
        }
        if rest != 0 {
            items.push((Target::Other(rest), rest));
        }
        self.partition(&items, r, sc, depth, out);
    }

    fn partition(&self, items: &[(Target, u64)], r: Rect, sc: f32, depth: usize, out: &mut Vec<(Rect, Target)>) {
        if items.is_empty() || r.w < 2.0 || r.h < 2.0 || out.len() >= 1024 {
            return;
        }
        if let [(target, _)] = items {
            out.push((r, *target));
            if let Target::Tile(id) = *target {
                if self.item(id).kind == 0 && r.w >= 36.0 * sc && r.h >= 36.0 * sc {
                    let inner = Rect::new(r.x + 3.0 * sc, r.y + 21.0 * sc, r.w - 6.0 * sc, r.h - 24.0 * sc);
                    self.tiles(id, inner, sc, depth + 1, out);
                }
            }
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
        self.partition(&items[..mid], a, sc, depth, out);
        self.partition(&items[mid..], b, sc, depth, out);
    }
}

impl Form {
    pub(in crate::ui) fn layout_map(&mut self, w: f32, h: f32, sc: f32) -> bool {
        let Kind::SpaceMap(map) = &mut self.kind else { return false };
        let s = |v: f32| (v * sc).round();
        let width = (w - s(24.0)).min(s(1240.0)).max(1.0);
        let height = (h - s(32.0)).min(s(880.0)).max(1.0);
        let x = ((w - width) / 2.0).round();
        let y = ((h - height) / 2.0).round();
        self.rect = Rect::new(x, y, width, height);
        map.arrange(Rect::new(x + s(12.0), y + s(60.0), (width - s(24.0)).max(1.0), (height - s(136.0)).max(1.0)), sc);
        let bw = ((width - s(48.0)) / 5.0).floor().min(s(160.0));
        self.button_rects = (0..5).map(|i| Rect::new(self.rect.right() - s(12.0) - bw - (4 - i) as f32 * (bw + s(6.0)), self.rect.bottom() - s(42.0), bw, s(30.0))).collect();
        true
    }
}
