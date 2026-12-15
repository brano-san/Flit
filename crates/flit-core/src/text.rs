use crate::atlas::{Atlas, Slot};
use crate::hash::{self, FxHashMap};
use crate::render::{Color, DrawList, Rect};
use crate::thumbs::ThumbAtlas;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FontFamily {
    Ui,
    Icons,
    Mono,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FontStyle {
    pub family: FontFamily,
    pub size_q: u16,
    pub bold: bool,
}

impl FontStyle {
    pub fn new(family: FontFamily, px: f32, bold: bool) -> Self {
        Self { family, size_q: (px * 4.0).round() as u16, bold }
    }
    pub fn px(&self) -> f32 {
        self.size_q as f32 / 4.0
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ShapedGlyph {
    pub font: u16,
    pub id: u16,
    pub x: f32,
    pub y: f32,
    pub cluster: u32,
}

#[derive(Clone, Debug, Default)]
pub struct ShapedText {
    pub glyphs: Vec<ShapedGlyph>,
    pub width: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Subpixel {
    #[default]
    None,
    Rgb,
    Bgr,
    Vrgb,
    Vbgr,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct GlyphMode {
    pub subpixel: Subpixel,
    pub hinting: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct GlyphKey {
    pub font: u16,
    pub id: u16,
    pub size_q: u16,
    pub subpx: u8,
    pub subpixel: Subpixel,
}

#[derive(Clone, Debug, Default)]
pub struct GlyphBitmap {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub color: bool,
    pub lcd: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
}

pub trait TextBackend {
    fn shape(&mut self, text: &str, style: FontStyle, out: &mut ShapedText);
    fn rasterize(&mut self, key: GlyphKey, out: &mut GlyphBitmap) -> bool;
    fn metrics(&mut self, style: FontStyle) -> FontMetrics;
    fn set_ui_family(&mut self, name: &str) -> bool {
        name.is_empty()
    }
    fn families(&mut self) -> Vec<String> {
        Vec::new()
    }
    fn set_mono_family(&mut self, name: &str) -> bool {
        name.is_empty()
    }
    fn glyph_mode(&mut self) -> GlyphMode {
        GlyphMode::default()
    }
}

#[derive(Default)]
pub struct Uploads {
    pub rects: Vec<(Slot, usize)>,
    pub data: Vec<u8>,
}

impl Uploads {
    pub fn clear(&mut self) {
        self.rects.clear();
        self.data.clear();
    }
}

#[derive(Clone, Copy)]
struct GlyphSlot {
    uv: [f32; 4],
    bounds: Rect,
    color: bool,
    lcd: bool,
}

struct Image {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    slot: Option<Slot>,
}

type ShapeMap = FxHashMap<u64, (Box<str>, ShapedText)>;

#[derive(Default)]
struct Shapes {
    now: ShapeMap,
    old: ShapeMap,
}

impl Shapes {
    fn clear(&mut self) {
        self.now.clear();
        self.old.clear();
    }

    fn age(&mut self) {
        if self.now.len() > MAX_SHAPES {
            self.old = std::mem::take(&mut self.now);
        }
    }

    fn get(&self, k: u64) -> &ShapedText {
        &self.now[&k].1
    }
}

const ELLIPSIS: &str = "…";
const MAX_SHAPES: usize = 30_000;

pub struct Gfx<B: TextBackend> {
    pub text: B,
    pub dl: DrawList,
    pub uploads: Uploads,
    atlas: Atlas,
    shapes: Shapes,
    glyphs: FxHashMap<GlyphKey, Option<GlyphSlot>>,
    images: FxHashMap<u64, Image>,
    aliases: FxHashMap<u64, u64>,
    metrics: FxHashMap<FontStyle, FontMetrics>,
    scratch: GlyphBitmap,
    pub atlas_reset: bool,
    pub thumbs: ThumbAtlas,
    pub(crate) max_texture_size: u32,
    ui_family: String,
    ui_found: bool,
    mono_family: String,
    mode: GlyphMode,
}

impl<B: TextBackend> Gfx<B> {
    pub fn new(text: B, atlas_size: u32) -> Self {
        Self {
            text,
            dl: DrawList::default(),
            uploads: Uploads::default(),
            atlas: Atlas::new(atlas_size),
            shapes: Default::default(),
            glyphs: Default::default(),
            images: Default::default(),
            aliases: Default::default(),
            metrics: Default::default(),
            scratch: GlyphBitmap::default(),
            atlas_reset: false,
            thumbs: ThumbAtlas::default(),
            max_texture_size: u32::MAX,
            ui_family: String::new(),
            ui_found: true,
            mono_family: String::new(),
            mode: GlyphMode::default(),
        }
    }

    pub fn glyph_mode(&self) -> GlyphMode {
        self.mode
    }

    pub fn set_mono_family(&mut self, name: &str) {
        if self.mono_family != name {
            self.text.set_mono_family(name);
            self.mono_family = name.to_owned();
            self.shapes.clear();
            self.metrics.clear();
        }
    }

    pub fn set_ui_family(&mut self, name: &str) -> bool {
        if self.ui_family != name {
            self.ui_found = self.text.set_ui_family(name);
            self.ui_family = name.to_owned();
            self.shapes.clear();
            self.metrics.clear();
        }
        self.ui_found
    }

    pub fn begin(&mut self, clear: Color) {
        self.dl.reset(clear);
        self.atlas_reset = false;
        let mode = self.text.glyph_mode();
        if mode != self.mode {
            self.mode = mode;
            self.reset_atlas();
        }
        self.thumbs.begin_frame();
        self.shapes.age();
    }

    pub fn set_texture_limit(&mut self, limit: u32) {
        self.max_texture_size = limit;
        self.thumbs = ThumbAtlas::with_limit(limit);
    }

    pub fn reset_atlas(&mut self) {
        self.split().1.reset();
    }

    fn split(&mut self) -> (&mut Shapes, GlyphCtx<'_, B>) {
        let Self { shapes, text, glyphs, images, atlas, uploads, dl, scratch, atlas_reset, mode, .. } = self;
        (shapes, GlyphCtx { text, glyphs, images, atlas, uploads, dl, scratch, atlas_reset, subpixel: mode.subpixel })
    }

    pub fn metrics(&mut self, style: FontStyle) -> FontMetrics {
        let text = &mut self.text;
        *self.metrics.entry(style).or_insert_with(|| text.metrics(style))
    }

    pub fn shape(&mut self, s: &str, style: FontStyle) -> &ShapedText {
        shape(&mut self.shapes, &mut self.text, s, style).1
    }

    pub fn measure(&mut self, s: &str, style: FontStyle) -> f32 {
        self.shape(s, style).width
    }

    pub fn caret_x(&mut self, s: &str, style: FontStyle, idx: usize) -> f32 {
        let t = self.shape(s, style);
        t.glyphs.iter().find(|g| g.cluster as usize >= idx).map_or(t.width, |g| g.x)
    }

    pub fn hit(&mut self, s: &str, style: FontStyle, x: f32) -> usize {
        let t = self.shape(s, style);
        let mut best = (s.len(), (t.width - x).abs());
        for g in &t.glyphs {
            let d = (g.x - x).abs();
            if d < best.1 {
                best = (g.cluster as usize, d);
            }
        }
        best.0
    }

    pub fn text(&mut self, x: f32, y: f32, s: &str, style: FontStyle, color: Color, max_w: f32) -> f32 {
        let (shapes, mut ctx) = self.split();
        let (k, t) = shape(shapes, ctx.text, s, style);
        if t.width <= max_w {
            for g in &t.glyphs {
                ctx.draw(x + g.x, y + g.y, g, style, color);
            }
            return t.width;
        }
        let (ell, ellipsis) = shape(shapes, ctx.text, ELLIPSIS, style);
        let ell_w = ellipsis.width;
        let avail = max_w - ell_w;
        let t = shapes.get(k);
        let mut end = 0.0;
        for (i, g) in t.glyphs.iter().enumerate() {
            let next = t.glyphs.get(i + 1).map_or(t.width, |n| n.x);
            if next > avail {
                break;
            }
            ctx.draw(x + g.x, y + g.y, g, style, color);
            end = next;
        }
        if avail > 0.0 {
            for g in &shapes.get(ell).glyphs {
                ctx.draw(x + end + g.x, y + g.y, g, style, color);
            }
        }
        end + ell_w
    }

    fn resolved(&self, key: u64) -> u64 {
        self.aliases.get(&key).copied().unwrap_or(key)
    }

    pub fn has_image(&self, key: u64) -> bool {
        self.images.contains_key(&self.resolved(key))
    }

    pub fn alias_image(&mut self, key: u64, image: u64) {
        self.images.remove(&key);
        self.aliases.insert(key, image);
    }

    pub fn image_size(&self, key: u64) -> Option<(u32, u32)> {
        self.images.get(&self.resolved(key)).map(|i| (i.w, i.h))
    }

    pub fn add_image(&mut self, key: u64, w: u32, h: u32, rgba: Vec<u8>) {
        debug_assert_eq!(rgba.len(), (w * h * 4) as usize);
        self.aliases.remove(&key);
        self.images.insert(key, Image { w, h, rgba, slot: None });
    }

    pub fn thumb(&mut self, key: u64, r: Rect, alpha: u8) -> bool {
        self.thumbs.draw(&mut self.dl, key, r, alpha)
    }

    pub fn image(&mut self, key: u64, r: Rect) -> bool {
        self.image_alpha(key, r, 255)
    }

    pub fn image_alpha(&mut self, key: u64, r: Rect, alpha: u8) -> bool {
        let key = self.resolved(key);
        let Some(img) = self.images.get_mut(&key) else { return false };
        let slot = match img.slot {
            Some(s) => s,
            None => {
                let s = match self.atlas.alloc(img.w, img.h) {
                    Some(s) => s,
                    None => {
                        self.reset_atlas();
                        return false;
                    }
                };
                self.uploads.rects.push((s, self.uploads.data.len()));
                self.uploads.data.extend_from_slice(&img.rgba);
                img.slot = Some(s);
                s
            }
        };
        let uv = uv(slot, self.atlas.size());
        self.dl.image(r, uv, alpha);
        true
    }
}

#[inline]
fn key(s: &str, style: FontStyle) -> u64 {
    hash::hash(&(s, style))
}

fn shape<'a, B: TextBackend>(shapes: &'a mut Shapes, text: &mut B, s: &str, style: FontStyle) -> (u64, &'a ShapedText) {
    let k = key(s, style);
    let Shapes { now, old } = shapes;
    let e = now.entry(k).or_insert_with(|| old.remove(&k).unwrap_or_else(|| (Box::from(""), ShapedText { glyphs: Vec::new(), width: -1.0 })));
    if e.1.width < 0.0 || &*e.0 != s {
        e.0 = s.into();
        e.1.glyphs.clear();
        text.shape(s, style, &mut e.1);
    }
    (k, &e.1)
}

pub fn lcd_allowed(color: Color) -> bool {
    color.0 >> 24 == 0xFF
}

fn uv(s: Slot, size: u32) -> [f32; 4] {
    let n = size as f32;
    [s.x as f32 / n, s.y as f32 / n, (s.x + s.w) as f32 / n, (s.y + s.h) as f32 / n]
}

struct GlyphCtx<'a, B> {
    text: &'a mut B,
    glyphs: &'a mut FxHashMap<GlyphKey, Option<GlyphSlot>>,
    images: &'a mut FxHashMap<u64, Image>,
    atlas: &'a mut Atlas,
    uploads: &'a mut Uploads,
    dl: &'a mut DrawList,
    scratch: &'a mut GlyphBitmap,
    atlas_reset: &'a mut bool,
    subpixel: Subpixel,
}

impl<B: TextBackend> GlyphCtx<'_, B> {
    #[inline]
    fn draw(&mut self, px: f32, py: f32, g: &ShapedGlyph, style: FontStyle, color: Color) {
        let ix = px.floor();
        let subpx = ((px - ix) * 4.0) as u8 & 3;
        let subpixel = if style.family == FontFamily::Icons { Subpixel::None } else { self.subpixel };
        let key = GlyphKey { font: g.font, id: g.id, size_q: style.size_q, subpx, subpixel };
        let gs = match self.glyphs.get(&key) {
            Some(s) => *s,
            None => self.cache_glyph(key),
        };
        if let Some(gs) = gs {
            let r = Rect { x: ix + gs.bounds.x, y: py.round() + gs.bounds.y, ..gs.bounds };
            if gs.color {
                self.dl.image(r, gs.uv, (color.0 >> 24) as u8);
            } else if gs.lcd && lcd_allowed(color) {
                self.dl.lcd_glyph(r, gs.uv, color);
            } else {
                self.dl.glyph(r, gs.uv, color);
            }
        }
    }

    #[cold]
    fn cache_glyph(&mut self, key: GlyphKey) -> Option<GlyphSlot> {
        let slot = self.rasterize(key);
        self.glyphs.insert(key, slot);
        slot
    }

    fn reset(&mut self) {
        self.atlas.clear();
        self.glyphs.clear();
        for img in self.images.values_mut() {
            img.slot = None;
        }
        self.uploads.clear();
        *self.atlas_reset = true;
    }

    fn rasterize(&mut self, key: GlyphKey) -> Option<GlyphSlot> {
        self.scratch.data.clear();
        self.scratch.color = false;
        self.scratch.lcd = false;
        if !self.text.rasterize(key, self.scratch) || self.scratch.width == 0 || self.scratch.height == 0 {
            return None;
        }
        let (w, h) = (self.scratch.width, self.scratch.height);
        let per_pixel = if self.scratch.color || self.scratch.lcd { 4 } else { 1 };
        if self.scratch.data.len() != (w * h) as usize * per_pixel {
            return None;
        }
        let slot = match self.atlas.alloc(w, h) {
            Some(s) => s,
            None => {
                self.reset();
                self.atlas.alloc(w, h)?
            }
        };
        let bm = &*self.scratch;
        self.uploads.rects.push((slot, self.uploads.data.len()));
        if bm.color || bm.lcd {
            self.uploads.data.extend_from_slice(&bm.data);
        } else {
            self.uploads.data.extend(bm.data.iter().flat_map(|&a| [a, a, a, a]));
        }
        let bounds = Rect::new(bm.left as f32, -(bm.top as f32), w as f32, h as f32);
        Some(GlyphSlot { uv: uv(slot, self.atlas.size()), bounds, color: bm.color, lcd: bm.lcd && !bm.color })
    }
}

#[cfg(test)]
#[path = "../test/text.rs"]
pub(crate) mod tests;
