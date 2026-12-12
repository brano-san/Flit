use super::*;
use crate::render::Color;
use crate::theme::{Theme, TAG_COLORS};
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::ui::widgets::Paint;

impl Report {
    fn color(&self, k: u16, t: &Theme) -> Color {
        match k {
            0 => t.accent,
            1 | 2 => t.text_dim,
            _ => {
                let hash = self.kinds[k as usize].ext.bytes().fold(0usize, |v, b| v.wrapping_mul(31).wrapping_add(b as usize));
                Color::rgb(TAG_COLORS[hash % TAG_COLORS.len()].1)
            }
        }
    }
}

impl App {
    pub(in crate::ui) fn draw_map<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, sc: f32) -> bool {
        let Some(f) = &self.dialogs.form else { return false };
        let Kind::SpaceMap(map) = &f.kind else { return false };
        let v = &map.view;
        let data = &map.report;
        let s = |v: f32| (v * sc).round();
        let p = f.rect;
        let area = v.area;
        let font = FontStyle::new(FontFamily::Ui, 13.0 * sc, false);
        let small = FontStyle::new(FontFamily::Ui, 12.0 * sc, false);
        let bold = FontStyle::new(FontFamily::Ui, 15.0 * sc, true);
        let decimal = self.style.decimal;
        Paint::new(g, t, sc).frame(p);
        g.text(area.x, p.y + s(22.0), &format!("{} · {}", f.title, data.path(&map.path, v.root).display()), bold, t.text, area.w);
        g.text(area.x, p.y + s(44.0), &f.note, font, if f.error { t.error } else { t.text_dim }, area.w);
        g.dl.rect(area, t.input_bg);
        let mut detail = if v.types { data.ranking.get(v.cursor).copied().map(Target::Kind) } else { map.selected().map(Target::Tile) };
        for (i, &(r, target)) in v.rects.iter().enumerate() {
            let hot = self.hover == Hit::FormTile(0, i);
            let active = map.active(target);
            if hot {
                detail = Some(target);
            }
            let x = r.x + s(6.0);
            let y = r.y + s(16.0);
            match target {
                Target::Tile(_) | Target::Other(_) => {
                    let kind = if let Target::Tile(id) = target { data.item(id).kind } else { 2 };
                    let tile = r.inset(1.0, 1.0);
                    let color = data.color(kind, t);
                    let marked = v.highlight == Some(kind);
                    let dim = v.highlight.is_some() && !marked;
                    g.dl.rect(tile, t.input_bg);
                    g.dl.rect(
                        tile,
                        color.alpha(if hot || marked {
                            0x78
                        } else if dim {
                            0x12
                        } else if kind == 0 {
                            0x22
                        } else {
                            0x50
                        }),
                    );
                    if r.w > s(38.0) && r.h > s(20.0) {
                        let text = match target {
                            Target::Tile(id) if r.w < s(160.0) => data.label(id),
                            _ => data.detail(target, decimal),
                        };
                        g.text(x, r.y + s(14.0), &text, small, if dim { t.text_dim } else { t.text }, r.w - s(12.0));
                    }
                    if (active || marked || hot) && tile.w > s(4.0) && tile.h > s(4.0) {
                        g.dl.outline(tile, if marked { color } else { t.accent }, s(2.0), s(2.0));
                    }
                }
                Target::Switch(_) => {
                    g.dl.rect(
                        r,
                        if active {
                            t.selection
                        } else if hot {
                            t.hover
                        } else {
                            t.chrome
                        },
                    );
                    Paint::new(g, t, sc).centered(r, &data.detail(target, decimal), small, if active { t.accent } else { t.text });
                    if active {
                        g.dl.rect(Rect::new(r.x, r.bottom() - s(2.0), r.w, s(2.0)), t.accent);
                    }
                }
                Target::Row(id, depth) => {
                    let n = data.item(id);
                    let indent = s(12.0) * depth.min(5) as f32;
                    let width = r.w - s(88.0) - indent;
                    let color = data.color(n.kind, t);
                    let frac = n.bytes as f32 / data.item(n.parent).bytes.max(1) as f32;
                    if active || hot {
                        g.dl.rect(r, if hot { t.hover } else { t.selection });
                    }
                    if data.children(id).is_empty() {
                        g.dl.rect(Rect::new(x + indent, r.y + s(8.0), s(8.0), s(8.0)), color);
                    } else {
                        let expanded = matches!(v.rects.get(i+1),Some((_,Target::Row(_,d))) if *d>depth);
                        g.dl.rect(Rect::new(x + indent, r.y + s(11.0), s(8.0), s(2.0)), color);
                        if !expanded {
                            g.dl.rect(Rect::new(x + indent + s(3.0), r.y + s(8.0), s(2.0), s(8.0)), color);
                        }
                    }
                    g.dl.rect(Rect::new(x + indent, r.bottom() - s(2.0), (r.w - indent - s(12.0)) * frac, s(2.0)), color.alpha(0x70));
                    g.text(x + indent + s(12.0), y, &data.label(id), small, t.text, width.max(0.0));
                    g.text(r.right() - s(68.0), y, &size(n.bytes, decimal), small, t.text_dim, s(66.0));
                }
                Target::Kind(k) => {
                    let sum = &data.kinds[k as usize];
                    if active || hot {
                        g.dl.rect(r, if hot { t.hover } else { t.selection });
                    }
                    if f.focus == TYPES && data.ranking.get(v.cursor) == Some(&k) {
                        g.dl.outline(r, t.focus_ring, s(3.0), s(1.0));
                    }
                    g.dl.rect(Rect::new(x, r.y + s(8.0), s(9.0), s(9.0)), data.color(k, t));
                    g.text(x + s(15.0), y, &data.extension(k), font, t.text, r.w - s(94.0));
                    g.text(r.right() - s(68.0), y, &size(sum.bytes, decimal), small, t.text, s(66.0));
                    g.text(x + s(15.0), y + s(18.0), &crate::trn!(P::DetailsCountFiles, sum.files), small, t.text_dim, r.w - s(94.0));
                    g.text(r.right() - s(68.0), y + s(18.0), &data.share(k), small, t.text_dim, s(66.0));
                }
            }
        }
        if let Some(bar) = v.bar {
            g.dl.rect(bar, t.scrollbar);
        }
        if let Some(target) = detail {
            g.text(area.x, area.bottom() + s(21.0), &data.detail(target, decimal), font, t.text, area.w);
        }
        for (i, (&r, label)) in f.button_rects.iter().zip(&f.buttons).enumerate() {
            let mut paint = Paint::new(g, t, sc);
            if map.enabled(i) {
                paint.button(r, label, font, (f.focus == i || self.hover == Hit::Form(i)).then_some(t.accent));
            } else {
                paint.centered(r, label, font, t.text_dim);
            }
        }
        true
    }
}
