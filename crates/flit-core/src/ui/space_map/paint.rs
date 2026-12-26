use super::group::Group;
use super::layout::{FOOT_H, LEGEND_H, TILE_HEAD, TOP_H};
use super::*;
use crate::render::Color;
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::theme::{ink_on, mix, space_color, Theme};
use crate::ui::widgets::{baseline, Paint};

const G_STOP: &str = "\u{E922}";
const G_REFRESH: &str = "\u{E72C}";
const DIMMED: f32 = 0.16;
const TILE_FILL: f32 = 0.62;
const COUNTED_W: f32 = 340.0;

fn group_color(group: Group, t: &Theme) -> Color {
    group.slot().map_or(t.text_dim, |slot| space_color(slot, t.bg))
}

fn folder_fill(depth: u8, t: &Theme) -> Color {
    mix(t.bg, t.text, 0.05 + 0.035 * f32::from(depth.min(7)))
}

struct Fonts {
    text: FontStyle,
    small: FontStyle,
    bold: FontStyle,
    icons: FontStyle,
}

impl Map {
    fn draw_top<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, f: &Fonts, decimal: bool, lit: &dyn Fn(Spot) -> f32) {
        let sc = self.view.scale;
        let s = |v: f32| (v * sc).round();
        let area = self.view.area;
        let row = Rect::new(area.x + s(8.0), area.y + s(5.0), (area.w - s(16.0)).max(0.0), s(28.0));
        let mut controls = Vec::new();
        let mut right = row.right();
        for (spot, glyph) in [(Spot::Close, crate::ui::G_CLOSE), (Spot::Scan, if self.scanning() { G_STOP } else { G_REFRESH })] {
            right -= s(30.0);
            controls.push((Rect::new(right, row.y, s(28.0), row.h), spot, Some(glyph)));
        }
        let metric = self.metric_label();
        let w = (g.measure(metric, f.small) + s(20.0)).ceil();
        right -= w + s(6.0);
        controls.push((Rect::new(right, row.y + s(2.0), w, row.h - s(4.0)), Spot::Metric, None));
        controls.push((Rect::new(row.x, row.y, s(28.0), row.h), Spot::Up, Some(crate::ui::G_UP)));
        for (r, spot, glyph) in controls {
            let on = self.enabled(spot);
            let state = if on { crate::ui::widgets::Button::lit(lit(spot)) } else { crate::ui::widgets::Button::Off };
            let mut p = Paint::new(g, t, sc);
            match glyph {
                Some(glyph) => p.icon_button(r, glyph, f.icons, state, t.text),
                None => p.button(r, metric, f.small, (lit(spot) > 0.5).then_some(t.accent)),
            }
            self.view.controls.push((r, spot));
        }
        let mut crumbs = vec![0];
        crumbs.extend(self.report.trail(self.view.root, 0));
        let room = right - row.x - s(40.0);
        let gap = s(18.0);
        let labels: Vec<(u32, String, f32)> = crumbs
            .into_iter()
            .map(|id| {
                let label = self.crumb_label(id);
                let w = (g.measure(&label, f.bold) + s(10.0)).ceil().min(s(240.0));
                (id, label, w)
            })
            .collect();
        let mut first = labels.len().saturating_sub(1);
        let mut used = labels.last().map_or(0.0, |l| l.2);
        while first > 0 && used + labels[first - 1].2 + gap <= room {
            first -= 1;
            used += labels[first].2 + gap;
        }
        let mut x = row.x + s(34.0);
        let end = right - s(6.0);
        for (k, (id, label, w)) in labels.iter().enumerate().skip(first) {
            if k > first {
                let y = baseline(g, row, f.small);
                g.text(x + s(5.0), y, "›", f.small, t.text_dim, gap);
                x += gap;
            }
            let r = Rect::new(x, row.y + s(2.0), w.min((end - x).max(0.0)), row.h - s(4.0));
            let hot = lit(Spot::Crumb(*id));
            if hot > 0.0 {
                g.dl.round_rect(r, t.hover, s(4.0));
            }
            let ink = if k + 1 == labels.len() { t.text } else { t.text_dim };
            let y = baseline(g, r, f.bold);
            g.text(r.x + s(5.0), y, label, f.bold, ink, (r.w - s(8.0)).max(0.0));
            self.view.controls.push((r, Spot::Crumb(*id)));
            x += w;
        }
        let failed = matches!(self.state, State::Failed(_));
        g.text(row.x + s(4.0), area.y + s(47.0), &self.note(decimal), f.small, if failed { t.error } else { t.text_dim }, row.w - s(8.0));
        let bar = Rect::new(row.x, area.y + s(TOP_H - 10.0), row.w, s(4.0));
        self.draw_usage(g, t, bar);
    }

    fn draw_usage<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, bar: Rect) {
        let counted = self.fresh.as_ref().unwrap_or(&self.report).item(0).disk;
        let Some((total, free)) = self.volume else { return };
        let radius = bar.h / 2.0;
        g.dl.round_rect(bar, t.button_pressed, radius);
        let part = |bytes: u64| (bar.w * (bytes as f64 / total.max(1) as f64) as f32).clamp(0.0, bar.w);
        let used = part(total.saturating_sub(free));
        if used >= bar.h {
            g.dl.round_rect(Rect { w: used, ..bar }, mix(t.bg, t.text, 0.35), radius);
        }
        let known = part(counted).min(used);
        if known >= bar.h {
            g.dl.round_rect(Rect { w: known, ..bar }, t.accent, radius);
        }
    }

    fn draw_tabs<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, f: &Fonts, lit: &dyn Fn(Spot) -> f32) {
        let r = self.view.tabs;
        if r.w <= 0.0 {
            return;
        }
        let sc = self.view.scale;
        let w = (r.w / Side::ALL.len() as f32).floor();
        for (k, side) in Side::ALL.into_iter().enumerate() {
            let tab = Rect::new(r.x + k as f32 * w, r.y, w, r.h);
            let (on, hot) = (side == self.view.side, lit(Spot::Side(side)));
            g.dl.rect(tab, if on { t.selection } else { t.chrome });
            if hot > 0.0 && !on {
                g.dl.rect(tab, t.hover);
            }
            let label = self.side_label(side);
            let pad = (6.0 * sc).round();
            let tw = g.measure(&label, f.small).min(tab.w - 2.0 * pad);
            let y = baseline(g, tab, f.small);
            g.text((tab.x + (tab.w - tw) / 2.0).round(), y, &label, f.small, if on { t.accent } else { t.text }, tab.w - 2.0 * pad);
            if on {
                g.dl.rect(Rect::new(tab.x, tab.bottom() - (2.0 * sc).round(), tab.w, (2.0 * sc).round()), t.accent);
            }
            self.view.controls.push((tab, Spot::Side(side)));
        }
    }

    fn draw_rows<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, f: &Fonts, decimal: bool, lit: &dyn Fn(Spot) -> f32) {
        let v = &self.view;
        let s = |x: f32| (x * v.scale).round();
        let whole = self.report.size(v.root).max(1);
        let counted = v.list.w >= s(COUNTED_W);
        for &(r, spot, depth) in &v.shown {
            let (marked, total, group) = match spot {
                Spot::Row(id) | Spot::File(id) => (v.marks.contains(&id), self.report.totals(id), self.report.group(self.report.item(id).kind)),
                Spot::Kind(k) => (v.only == Some(k), self.digest.kinds.iter().find(|sum| sum.kind == k).map_or_else(Totals::default, |sum| sum.total), self.report.group(k)),
                _ => continue,
            };
            let bytes = self.report.measure(total);
            if marked {
                g.dl.rect(r, t.selection);
            }
            if lit(spot) > 0.0 {
                g.dl.rect(r, t.hover);
            }
            if matches!(spot, Spot::Row(id) | Spot::File(id) if id == v.focus) {
                g.dl.outline(r, t.focus_ring, s(3.0), 1.0);
            }
            let line = Rect { h: s(24.0), ..r };
            let y = baseline(g, line, f.small);
            let x = r.x + s(8.0) + s(12.0) * depth.min(8) as f32;
            let right = r.right() - s(8.0);
            let amount = size(bytes, decimal);
            let aw = g.measure(&amount, f.small);
            g.text(right - aw, y, &amount, f.small, t.text, aw + 1.0);
            if let Spot::Row(id) = spot {
                let share = percent(bytes, whole);
                let share_right = right - s(66.0);
                let sw = g.measure(&share, f.small);
                g.text(share_right - sw, y, &share, f.small, t.text_dim, sw + 1.0);
                let dir = self.report.is_dir(id);
                let color = if dir { t.accent } else { group_color(group, t) };
                if dir && !self.report.children(id).is_empty() {
                    let turned = self.report.within(v.opened, id);
                    g.dl.chevron((x + s(4.0), r.y + r.h / 2.0), s(7.0), if turned { 90.0 } else { 0.0 }, s(1.5).max(1.0), t.text_dim);
                } else if !dir {
                    g.dl.rect(Rect::new(x, r.y + s(8.0), s(8.0), s(8.0)), color);
                }
                let mut name_right = share_right - sw - s(6.0);
                if counted && dir {
                    let count = crate::i18n::num(u64::from(total.files)).to_string();
                    let cw = g.measure(&count, f.small);
                    let count_right = share_right - s(52.0);
                    g.text(count_right - cw, y, &count, f.small, t.text_dim, cw + 1.0);
                    name_right = count_right - cw - s(6.0);
                }
                let over = self.report.size(self.report.item(id).parent).max(1);
                let track = right - x;
                g.dl.rect(Rect::new(x, r.bottom() - s(2.0), (track * (bytes as f64 / over as f64) as f32).max(1.0), s(2.0)), color.alpha(0x90));
                g.text(x + s(14.0), y, &self.report.label(id, id), f.small, t.text, (name_right - x - s(14.0)).max(0.0));
                continue;
            }
            g.dl.rect(Rect::new(x, r.y + s(8.0), s(9.0), s(9.0)), group_color(group, t));
            let (name, under) = match spot {
                Spot::File(id) => (self.report.label(id, id), self.folder_of(id)),
                Spot::Kind(k) => (self.report.kind_label(k), crate::trn!(P::DetailsCountFiles, total.files)),
                _ => continue,
            };
            g.text(x + s(16.0), y, &name, f.small, t.text, (right - aw - s(8.0) - x - s(16.0)).max(0.0));
            let below = Rect::new(r.x, r.y + s(19.0), r.w, s(18.0));
            let yb = baseline(g, below, f.small);
            let share = percent(bytes, whole);
            let sw = g.measure(&share, f.small);
            g.text(right - sw, yb, &share, f.small, t.text_dim, sw + 1.0);
            g.text(x + s(16.0), yb, &under, f.small, t.text_dim, (right - sw - s(8.0) - x - s(16.0)).max(0.0));
        }
        if v.thumb.h > 0.0 {
            g.dl.round_rect(v.thumb, if lit(Spot::Thumb) > 0.0 { t.scrollbar_hover } else { t.scrollbar }, v.thumb.w / 2.0);
        }
    }

    fn folder_of(&self, id: u32) -> String {
        let trail = self.report.trail(id, self.view.root);
        let names: Vec<_> = trail.iter().take(trail.len().saturating_sub(1)).map(|&id| crate::name::display(self.report.name(id))).collect();
        names.join("/")
    }

    fn tile_text(&self, tile: &Tile, decimal: bool, wide: bool) -> String {
        let total = tile.rest.unwrap_or_else(|| self.report.totals(tile.id));
        let name = if tile.rest.is_some() { crate::trn!(P::DetailsCountFiles, total.files) } else { self.report.label(tile.id, tile.end) };
        if wide {
            format!("{name} · {}", size(self.report.measure(total), decimal))
        } else {
            name
        }
    }

    fn draw_tiles<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, f: &Fonts, decimal: bool, lit: &dyn Fn(Spot) -> f32) {
        let v = &self.view;
        let s = |x: f32| (x * v.scale).round();
        g.dl.rect(v.canvas, folder_fill(0, t));
        let line = s(1.0).max(1.0);
        for tile in &v.tiles {
            let gap = if tile.r.w > 6.0 && tile.r.h > 6.0 { line } else { 0.0 };
            let r = Rect::new(tile.r.x, tile.r.y, (tile.r.w - gap).max(1.0), (tile.r.h - gap).max(1.0));
            let spot = if tile.rest.is_some() { Spot::Rest(tile.id) } else { Spot::Tile(tile.id) };
            let kind = self.report.item(tile.id).kind;
            let folder = kind == DIR;
            let wanted = v.only.is_none_or(|k| !folder && k == kind);
            let fill = if folder { folder_fill(tile.depth + 1, t) } else { mix(t.bg, group_color(self.report.group(kind), t), if wanted { TILE_FILL } else { DIMMED }) };
            g.dl.rect(r, fill);
            if folder && tile.rest.is_none() && r.w > s(8.0) && r.h > s(8.0) {
                g.dl.outline(r, mix(fill, t.text, 0.22), s(2.0), line);
            }
            if tile.rest.is_some() && r.w > s(16.0) && r.h > s(16.0) {
                Paint::new(g, t, v.scale).dashed(r, t.text_dim.alpha(0x60));
            }
            let hot = lit(spot);
            if hot > 0.0 {
                g.dl.rect(r, t.hover);
            }
            if r.w > s(34.0) && r.h > s(16.0) && (tile.head || !tile.open) {
                let head = Rect::new(r.x + s(5.0), r.y, r.w - s(8.0), if tile.head { s(TILE_HEAD) } else { s(18.0).min(r.h) });
                let ink = if folder || !wanted { t.text_dim } else { ink_on(fill) };
                let ink = if folder && tile.rest.is_none() { t.text } else { ink };
                let y = baseline(g, head, f.small);
                g.text(head.x, y, &self.tile_text(tile, decimal, r.w > s(150.0)), f.small, ink, head.w);
            }
            let marked = tile.rest.is_none() && v.marks.contains(&tile.id);
            if marked || hot > 0.0 {
                g.dl.outline(r, if marked { t.accent } else { t.text }, s(2.0), if marked { s(2.0).max(2.0) } else { line });
            }
        }
    }

    fn draw_legend<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, f: &Fonts) {
        let v = &self.view;
        let s = |x: f32| (x * v.scale).round();
        let r = Rect::new(v.canvas.x, v.canvas.bottom(), v.canvas.w, s(LEGEND_H));
        let y = baseline(g, r, f.small);
        let mut x = r.x + s(2.0);
        for group in Group::ALL {
            let label = group.title().t();
            let w = g.measure(label, f.small) + s(26.0);
            if x + w > r.right() {
                break;
            }
            g.dl.rect(Rect::new(x, r.y + ((r.h - s(9.0)) / 2.0).round(), s(9.0), s(9.0)), group_color(group, t));
            g.text(x + s(13.0), y, label, f.small, t.text_dim, w);
            x += w;
        }
    }

    fn draw_foot<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme, f: &Fonts, decimal: bool, lit: &dyn Fn(Spot) -> f32) {
        let sc = self.view.scale;
        let s = |v: f32| (v * sc).round();
        let area = self.view.area;
        let row = Rect::new(area.x + s(8.0), area.bottom() - s(FOOT_H) + s(5.0), area.w - s(16.0), s(29.0));
        let mut right = row.right();
        for spot in [Spot::Delete, Spot::Show, Spot::Open] {
            let label = self.spot_name(spot, decimal);
            let w = (g.measure(&label, f.text) + s(24.0)).ceil().max(s(80.0));
            if right - w < row.x {
                break;
            }
            right -= w;
            let r = Rect::new(right, row.y, w, row.h);
            let mut p = Paint::new(g, t, sc);
            if self.enabled(spot) {
                p.button(r, &label, f.text, (lit(spot) > 0.5).then_some(if spot == Spot::Delete { t.destructive } else { t.accent }));
            } else {
                p.centered(r, &label, f.text, t.text_dim.alpha(0x80));
            }
            self.view.controls.push((r, spot));
            right -= s(6.0);
        }
        let picked = self.picked();
        let text = match picked.as_slice() {
            [] => S::SpaceMapHint.t().to_owned(),
            [one] => self.detail(Spot::Tile(*one), decimal).map_or_else(String::new, |(path, facts)| format!("{} · {path}", facts.join(" · "))),
            many => crate::trn!(P::SpaceMapChosen, many.len(), size = size(self.report.measure(self.picked_total()), decimal)),
        };
        let y = baseline(g, row, f.small);
        g.text(row.x + s(4.0), y, &text, f.small, if picked.is_empty() { t.text_dim } else { t.text }, (right - row.x - s(12.0)).max(0.0));
    }
}

impl App {
    pub(in crate::ui) fn draw_map<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let k = self.tabs.cur;
        let Some(mut map) = self.tabs.items[k].map.take() else { return };
        let sc = self.scale;
        let fonts = Fonts { text: self.ui_font(13.0), small: self.ui_font(12.0), bold: FontStyle::new(FontFamily::Ui, 13.0 * sc, true), icons: self.icon_font(12.0) };
        let decimal = self.style.decimal;
        let lit = |spot: Spot| self.lit(Hit::Map(spot));
        g.dl.rect(map.view.area, t.bg);
        map.view.controls.clear();
        map.draw_top(g, t, &fonts, decimal, &lit);
        map.draw_tabs(g, t, &fonts, &lit);
        map.draw_rows(g, t, &fonts, decimal, &lit);
        map.draw_tiles(g, t, &fonts, decimal, &lit);
        map.draw_legend(g, t, &fonts);
        map.draw_foot(g, t, &fonts, decimal, &lit);
        self.tabs.items[k].map = Some(map);
    }
}
