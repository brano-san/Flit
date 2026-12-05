use crate::input::Key;
use crate::render::Rect;
use crate::text::{FontFamily, FontStyle, TextBackend};
use crate::ui::menu::MenuImage;
use crate::ui::widgets::Paint;

const TILE_WIDTH: f32 = 112.0;
const TILE_HEIGHT: f32 = 86.0;
pub(super) const ICON_SIZE: f32 = 32.0;

pub(crate) struct Tile {
    pub name: String,
    pub value: String,
    pub glyph: &'static str,
    pub image: Option<MenuImage>,
}

impl Tile {
    pub(super) fn draw_icon<B: TextBackend>(&self, p: &mut Paint<B>, area: Rect, pixels: u32) {
        let drawn = self.image.as_ref().is_some_and(|image| crate::ui::context::draw_image_px(p.g, image, area, pixels, 0xFF));
        if !drawn && !self.glyph.is_empty() {
            p.centered(area, self.glyph, FontStyle::new(FontFamily::Icons, area.h * 0.8, false), p.t.text);
        }
    }
}

pub(crate) struct Tiles {
    pub label: String,
    pub tiles: Vec<Tile>,
    pub(super) selected: usize,
    columns: usize,
    row_height: f32,
    pub(super) height: f32,
    scroll: f32,
}

impl Tiles {
    pub fn new(label: String, tiles: Vec<Tile>, current: usize) -> Self {
        let selected = current.min(tiles.len().saturating_sub(1));
        Self { label, tiles, selected, columns: 1, row_height: TILE_HEIGHT, height: 0.0, scroll: 0.0 }
    }

    pub fn current(&self) -> Option<&Tile> {
        self.tiles.get(self.selected)
    }

    pub(super) fn layout(&mut self, width: f32, room: f32, scale: f32) {
        let columns = ((width - 8.0 * scale) / (TILE_WIDTH * scale)).floor().max(1.0) as usize;
        let row_height = (TILE_HEIGHT * scale).round().max(1.0);
        let height = room.min(4.5 * row_height).round().max(1.0);
        if (self.columns, self.row_height, self.height) != (columns, row_height, height) {
            self.columns = columns;
            self.row_height = row_height;
            self.height = height;
            self.reveal();
        }
    }

    fn max_scroll(&self) -> f32 {
        (self.tiles.len().div_ceil(self.columns) as f32 * self.row_height - self.height).max(0.0)
    }

    pub(super) fn scroll_by(&mut self, delta: f32) {
        self.scroll = (self.scroll + delta).clamp(0.0, self.max_scroll());
    }

    fn reveal(&mut self) {
        let top = (self.selected / self.columns) as f32 * self.row_height;
        self.scroll = self.scroll.min(top).max(top + self.row_height - self.height).clamp(0.0, self.max_scroll());
    }

    pub(super) fn select(&mut self, i: usize) {
        if i < self.tiles.len() {
            self.selected = i;
            self.reveal();
        }
    }

    pub(super) fn navigate(&mut self, key: Key) -> bool {
        let last = self.tiles.len().saturating_sub(1);
        let page = ((self.height / self.row_height).floor() as usize).max(1) * self.columns;
        let i = self.selected;
        let next = match key {
            Key::Left => i.saturating_sub(1),
            Key::Right => (i + 1).min(last),
            Key::Up => i.checked_sub(self.columns).unwrap_or(i),
            Key::Down if i / self.columns < last / self.columns => (i + self.columns).min(last),
            Key::Down => i,
            Key::Home => 0,
            Key::End => last,
            Key::PageUp => i.saturating_sub(page),
            Key::PageDown => (i + page).min(last),
            _ => return false,
        };
        self.select(next);
        true
    }

    fn cell(&self, area: Rect, i: usize) -> Rect {
        let gutter = if self.max_scroll() > 0.0 { self.row_height * 8.0 / TILE_HEIGHT } else { 0.0 };
        let width = (area.w - gutter).max(0.0) / self.columns as f32;
        Rect::new(area.x + (i % self.columns) as f32 * width, area.y + (i / self.columns) as f32 * self.row_height - self.scroll, width, self.row_height).snap()
    }

    pub(super) fn bounds(&self, area: Rect, i: usize) -> Rect {
        let cell = self.cell(area, i);
        let top = cell.y.max(area.y);
        let height = cell.bottom().min(area.bottom()) - top;
        if height > 0.0 {
            Rect::new(cell.x, top, cell.w, height)
        } else {
            Rect::default()
        }
    }

    pub(super) fn hit(&self, area: Rect, x: f32, y: f32) -> Option<usize> {
        (0..self.tiles.len()).find(|&i| self.bounds(area, i).contains(x, y))
    }

    pub(super) fn draw<B: TextBackend>(&self, p: &mut Paint<B>, area: Rect, focused: bool, hover: Option<usize>) {
        let sc = p.s;
        let s = |v: f32| (v * sc).round();
        let font = FontStyle::new(FontFamily::Ui, 12.0 * sc, false);
        let metrics = p.g.metrics(font);
        let line_height = (metrics.ascent + metrics.descent).ceil();
        p.g.dl.set_clip(Some(area));
        p.g.dl.round_rect(area, p.t.input_bg, s(4.0));
        for (i, tile) in self.tiles.iter().enumerate() {
            let cell = self.cell(area, i);
            if cell.y >= area.bottom() {
                break;
            }
            if cell.bottom() <= area.y {
                continue;
            }
            let body = cell.inset(s(3.0), s(3.0));
            if i == self.selected {
                p.g.dl.round_rect(body, p.t.selection, s(4.0));
                if focused {
                    p.g.dl.outline(body, p.t.accent, s(4.0), sc.max(1.0));
                }
            } else if hover == Some(i) {
                p.g.dl.round_rect(body, p.t.hover, s(4.0));
            }
            let size = s(ICON_SIZE);
            let icon = Rect::new((body.x + (body.w - size) / 2.0).round(), body.y + s(6.0), size, size);
            tile.draw_icon(p, icon, size as u32);
            let width = (body.w - s(6.0)).max(1.0);
            let baseline = icon.bottom() + s(5.0) + metrics.ascent;
            if p.g.measure(&tile.name, font) <= width {
                p.centered(Rect::new(body.x, icon.bottom() + s(5.0), body.w, line_height), &tile.name, font, p.t.text);
            } else {
                let lines = crate::ui::settings_page::wrap(p.g, &tile.name, font, width);
                for (line, text) in lines.into_iter().take(2).enumerate() {
                    let lw = p.g.measure(text, font).min(width);
                    p.g.text((body.x + (body.w - lw) / 2.0).round(), (baseline + line as f32 * line_height).round(), text, font, p.t.text, width);
                }
            }
        }
        let max = self.max_scroll();
        if max > 0.0 {
            let track = (area.h - s(4.0)).max(1.0);
            let height = (track * area.h / (max + area.h)).max(s(16.0)).min(track);
            let offset = (track - height) * self.scroll / max;
            p.g.dl.round_rect(Rect::new(area.right() - s(6.0), area.y + s(2.0) + offset, s(4.0), height), p.t.scrollbar, s(2.0));
        }
        p.g.dl.outline(area, p.t.input_border, s(4.0), 1.0);
    }
}
