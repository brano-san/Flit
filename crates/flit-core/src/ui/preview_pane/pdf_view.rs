use super::{App, Bitmap, Content, Effect, GenToken, Gfx, Kind, PreviewRequest, Rect, TextBackend, Theme};
use crate::hash::{self, FxHashMap, FxHashSet};
use crate::i18n::S;
use crate::preview::pdf::{Size, Tile, PAGE_PX};

const PENDING_LIMIT: usize = 4;
type Part = (usize, Option<Tile>);

pub(super) struct PdfView {
    pub(super) pages: Vec<Option<Size>>,
    pub(super) title: String,
    pub(super) author: String,
    estimate: Size,
    tops: Vec<f32>,
    geometry: (f32, f32),
    pending: FxHashMap<Part, (u64, GenToken)>,
    failed: FxHashSet<Part>,
    ready: Vec<(usize, Tile)>,
    pub(super) painted: bool,
}

impl PdfView {
    pub(super) fn new(document: crate::preview::pdf::Document) -> Self {
        let crate::preview::pdf::Document { pages, title, author } = document;
        let estimate = pages.iter().flatten().copied().next().unwrap_or(Size { width: 612.0, height: 792.0 });
        Self { pages, title, author, estimate, tops: Vec::new(), geometry: (0.0, 0.0), pending: FxHashMap::default(), failed: FxHashSet::default(), ready: Vec::new(), painted: false }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.ready.capacity() * size_of::<(usize, Tile)>()
            + self.title.capacity()
            + self.author.capacity()
            + self.pages.capacity() * size_of::<Option<Size>>()
            + self.tops.capacity() * size_of::<f32>()
            + self.pending.capacity() * size_of::<(Part, u64, GenToken)>()
            + self.failed.capacity() * size_of::<Part>()
    }

    pub(super) fn natural_width(&self, dpi: f32) -> f32 {
        self.estimate.width.clamp(1.0, 14400.0) * dpi * (96.0 / 72.0)
    }

    pub(super) fn arrange(&mut self, width: f32, gap: f32, scroll: &mut f32) -> f32 {
        if self.geometry != (width, gap) {
            let anchor = (!self.tops.is_empty() && *scroll > 0.0).then(|| self.position(*scroll));
            self.tops.clear();
            self.failed.clear();
            self.geometry = (width, gap);
            let mut y = gap;
            for size in &self.pages {
                self.tops.push(y);
                y += Self::height(size.unwrap_or(self.estimate), width) + gap;
            }
            self.tops.push(y);
            if let Some(position) = anchor {
                *scroll = self.offset(position);
            }
        }
        self.tops.last().copied().unwrap_or_default()
    }

    pub(super) fn position(&self, y: f32) -> (usize, f32) {
        let i = self.tops.partition_point(|&top| top <= y).saturating_sub(1).min(self.pages.len().saturating_sub(1));
        let height = (self.tops.get(i + 1).copied().unwrap_or_default() - self.tops[i] - self.geometry.1).max(1.0);
        (i, (y - self.tops[i]) / height)
    }

    pub(super) fn offset(&self, (i, fraction): (usize, f32)) -> f32 {
        let top = self.tops[i];
        top + fraction * (self.tops.get(i + 1).copied().unwrap_or_default() - top - self.geometry.1).max(1.0)
    }

    fn height(size: Size, width: f32) -> f32 {
        ((size.height / size.width).clamp(0.001, 1000.0) * width).round().clamp(1.0, 1_000_000.0)
    }

    fn measure(&mut self, i: usize, (w, h): (u32, u32), scroll: &mut f32) {
        let size = Size { width: w as f32, height: h as f32 };
        self.pages[i] = Some(size);
        if let Some(&top) = self.tops.get(i) {
            let width = self.geometry.0;
            let old_height = Self::height(self.estimate, width);
            let change = Self::height(size, width) - old_height;
            *scroll += ((*scroll - top) / old_height).clamp(0.0, 1.0) * change;
            for top in &mut self.tops[i + 1..] {
                *top += change;
            }
        }
    }

    pub(super) fn cancel(&mut self) {
        for (_, (_, token)) in self.pending.drain() {
            token.set(0);
        }
    }
}

impl Drop for PdfView {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn page_key(file: u64, part: Part) -> u64 {
    hash::hash(&("pdf-preview", file, part))
}

fn tiles(start: f32, end: f32, length: u32) -> impl Iterator<Item = u32> {
    let first = start.max(0.0) as u32 / PAGE_PX * PAGE_PX;
    (first..length.min(end.ceil() as u32)).step_by(PAGE_PX as usize)
}

fn tile_rect(tile: Tile, page: Rect) -> Rect {
    let x = |v: u32| (v.min(tile.width) as f32 / tile.width as f32 * page.w).round();
    let y = |v: u32| (v.min(tile.height) as f32 / tile.height as f32 * page.h).round();
    Rect::new(page.x + x(tile.x), page.y + y(tile.y), x(tile.x + PAGE_PX) - x(tile.x), y(tile.y + PAGE_PX) - y(tile.y))
}

impl App {
    pub fn on_pdf_page<B: TextBackend>(&mut self, g: &mut Gfx<B>, gen: u64, page: u32, image: Option<Bitmap>) {
        let p = &mut self.preview;
        let Content::Pdf(pdf) = &mut p.content else { return };
        let Some(&part) = pdf.pending.iter().find(|((i, _), (ask, _))| *ask == gen && *i as u32 + 1 == page).map(|(key, _)| key) else { return };
        pdf.pending.remove(&part);
        if !image.is_some_and(|b| {
            if b.width == 0 || b.height == 0 {
                return false;
            }
            if part.1.is_none() && pdf.pages[part.0].is_none() {
                pdf.measure(part.0, (b.width, b.height), &mut p.scroll);
            }
            if !g.thumbs.insert(page_key(p.key, part), b.width, b.height, &b.rgba) {
                return false;
            }
            if let Some(tile) = part.1 {
                pdf.ready.retain(|&(i, old)| g.thumbs.contains(page_key(p.key, (i, Some(old)))));
                pdf.ready.push((part.0, tile));
            }
            true
        }) {
            pdf.failed.insert(part);
        }
        self.dirty = true;
    }

    pub(super) fn draw_pdf<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) -> f32 {
        let font = self.ui_font(12.5);
        let gap = self.s(super::PAD);
        let p = &mut self.preview;
        let body = p.canvas();
        let area = p.viewport(self.scale);
        let Content::Pdf(pdf) = &mut p.content else { return 0.0 };
        let first = pdf.tops.partition_point(|&y| y <= body.y - area.y).saturating_sub(1);
        let last = pdf.tops.partition_point(|&y| y < body.bottom() - area.y).min(pdf.pages.len());
        pdf.painted = false;
        let mut missing = Vec::new();
        let mut detail = Vec::new();
        for i in first..last {
            let rect = Rect::new(area.x, area.y + pdf.tops[i], area.w, PdfView::height(pdf.pages[i].unwrap_or(pdf.estimate), area.w));
            if rect.bottom() <= body.y || rect.y >= body.bottom() {
                continue;
            }
            let base = page_key(p.key, (i, None));
            let base_failed = pdf.failed.contains(&(i, None));
            if !base_failed && (!g.thumbs.contains(base) || pdf.pages[i].is_none()) {
                missing.push((i, None));
            }
            let start = g.dl.instances.len();
            let mut failed = false;
            let mut complete = pdf.pages[i].is_some();
            if complete {
                let (width, height) = (rect.w as u32, rect.h as u32);
                for y in tiles(body.y - rect.y, body.bottom() - rect.y, height) {
                    for x in tiles(body.x - rect.x, body.right() - rect.x, width) {
                        let tile = Tile { x, y, width, height };
                        let Some((w, h)) = tile.dimensions() else { continue };
                        let part = (i, Some(tile));
                        let r = Rect::new(rect.x + x as f32, rect.y + y as f32, w as f32, h as f32);
                        if !g.thumbs.draw_stretched(&mut g.dl, page_key(p.key, part), r, 255) {
                            complete = false;
                            if pdf.failed.contains(&part) {
                                failed = true;
                            } else {
                                detail.push(part);
                            }
                        }
                    }
                }
            }
            let mut drawn = g.dl.instances.len() > start;
            if !complete {
                g.dl.beneath(start, |dl| {
                    drawn |= g.thumbs.draw_stretched(dl, base, rect, 255);
                    let mut prior = None;
                    for &(page, tile) in pdf.ready.iter().rev() {
                        let size = (tile.width, tile.height);
                        if page != i || size == (rect.w as u32, rect.h as u32) || prior.is_some_and(|s| s != size) {
                            continue;
                        }
                        let r = tile_rect(tile, rect);
                        if r.right() <= body.x || r.x >= body.right() || r.bottom() <= body.y || r.y >= body.bottom() {
                            continue;
                        }
                        if g.thumbs.draw_stretched(dl, page_key(p.key, (i, Some(tile))), r, 255) {
                            prior = Some(size);
                            drawn = true;
                        }
                    }
                });
            }
            if drawn {
                pdf.painted = true;
            } else {
                g.dl.rect(rect, t.input_bg);
                let label = if failed || base_failed && pdf.pages[i].is_none() { S::PreviewPdfFailed } else { S::PreviewLoading };
                let label_rect = Rect { y: rect.y.max(body.y), h: gap * 4.0, ..body };
                super::centered(g, label_rect, label.t(), font, t.text_dim);
            }
        }
        if p.holding {
            return area.h;
        }
        missing.extend(detail);
        pdf.pending.retain(|part, (_, token)| {
            if missing.contains(part) {
                true
            } else {
                token.set(0);
                false
            }
        });
        missing.retain(|part| !pdf.pending.contains_key(part));
        let count = PENDING_LIMIT.saturating_sub(pdf.pending.len());
        for (i, tile) in missing.into_iter().take(count) {
            let gen = self.gen();
            let p = &mut self.preview;
            let (Content::Pdf(pdf), Some(path)) = (&mut p.content, p.subject.as_ref().and_then(|s| s.path.clone())) else { break };
            let cancel = GenToken::default();
            cancel.set(gen);
            pdf.pending.insert((i, tile), (gen, cancel.clone()));
            let px = tile.map_or(PAGE_PX, |t| t.width.max(t.height));
            let req = PreviewRequest { gen, cancel, path, kind: Kind::Other, size: 0, details: false, px, style: self.style.clone() };
            self.effects.push(Effect::PreviewPdfPage { req, page: i as u32 + 1, tile });
        }
        area.h
    }
}
