use super::iff::Form;
use super::jb2::{self, Canvas, Symbol};
use super::{bzz, iw44, Info};
use flit_core::ui::Bitmap;

pub(super) const TARGET: u32 = 600;
const MAX_PAGE_PIXELS: usize = 64 << 20;
const MAX_DICTIONARIES: usize = 4;

struct Palette {
    colors: Vec<[u8; 3]>,
    blits: Vec<u16>,
}

struct Mask<'a> {
    width: usize,
    height: usize,
    words: Vec<u64>,
    factor: usize,
    columns: usize,
    rows: usize,
    palette: Option<&'a Palette>,
    sums: Vec<[u32; 4]>,
    blits: usize,
}

impl Canvas for Mask<'_> {
    fn start(&mut self, width: usize, height: usize) -> bool {
        if width == 0 || height == 0 || width.saturating_mul(height) > MAX_PAGE_PIXELS {
            return false;
        }
        let factor = width.max(height).div_ceil(TARGET as usize).max(1);
        self.width = width;
        self.height = height;
        self.words = vec![0; (width * height).div_ceil(64)];
        self.factor = factor;
        self.columns = width.div_ceil(factor);
        self.rows = height.div_ceil(factor);
        if self.palette.is_some() {
            self.sums = vec![[0; 4]; self.columns * self.rows];
        }
        true
    }

    fn blit(&mut self, symbol: &Symbol, x: i64, y: i64) {
        let color = self.palette.and_then(|p| {
            let index = match p.blits.get(self.blits) {
                Some(&i) => usize::from(i),
                None if p.blits.is_empty() => 0,
                None => usize::MAX,
            };
            p.colors.get(index).copied()
        });
        self.blits += 1;
        let (w, h) = (self.width as i64, self.height as i64);
        let left = x.max(0);
        let right = x.saturating_add(symbol.width as i64).min(w);
        if left >= right {
            return;
        }
        for (r, row) in symbol.bits.chunks(symbol.width.max(1)).enumerate().take(symbol.height) {
            let page_y = y.saturating_add(r as i64);
            if page_y < 0 || page_y >= h {
                continue;
            }
            let top = (h - 1 - page_y) as usize;
            for px in left..right {
                if row.get((px - x) as usize).is_none_or(|&b| b == 0) {
                    continue;
                }
                let at = top * self.width + px as usize;
                if let Some(word) = self.words.get_mut(at / 64) {
                    *word |= 1 << (at % 64);
                }
                if let (Some(c), Some(sum)) = (color, self.sums.get_mut((top / self.factor) * self.columns + px as usize / self.factor)) {
                    sum[0] += u32::from(c[0]);
                    sum[1] += u32::from(c[1]);
                    sum[2] += u32::from(c[2]);
                    sum[3] += 1;
                }
            }
        }
    }
}

pub(super) fn render(page: &Form, includes: &[Form], _info: Info) -> Option<Bitmap> {
    let Some(sjbz) = page.first(b"Sjbz") else { return background(page) };
    let palette = page.first(b"FGbz").and_then(palette);
    let mut mask = Mask { width: 0, height: 0, words: Vec::new(), factor: 1, columns: 0, rows: 0, palette: palette.as_ref(), sums: Vec::new(), blits: 0 };
    let dictionaries: Vec<&[u8]> = page.all(b"Djbz").chain(includes.iter().flat_map(|f| f.all(b"Djbz"))).take(MAX_DICTIONARIES).collect();
    jb2::decode(sjbz, &mut || library(&dictionaries), &mut mask)?;
    let back = background(page);
    let fore = if mask.palette.is_some() { None } else { foreground(page) };
    let (columns, rows, factor) = (mask.columns, mask.rows, mask.factor);
    let mut counts = vec![0u32; columns * rows];
    for (i, &word) in mask.words.iter().enumerate() {
        let mut bits = word;
        while bits != 0 {
            let at = i * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let (y, x) = (at / mask.width, at % mask.width);
            if let Some(c) = counts.get_mut((y / factor) * columns + x / factor) {
                *c += 1;
            }
        }
    }
    let mut rgba = vec![255u8; columns * rows * 4];
    for oy in 0..rows {
        let cell_h = (mask.height - oy * factor).min(factor);
        for ox in 0..columns {
            let cell = oy * columns + ox;
            let area = (cell_h * (mask.width - ox * factor).min(factor)) as f32;
            let cover = counts.get(cell).map_or(0.0, |&c| c as f32 / area).min(1.0);
            let bg = back.as_ref().map_or([255; 3], |b| sample(b, ox, oy, columns, rows));
            let fg = match (mask.sums.get(cell), &fore) {
                (Some(s), _) if s[3] > 0 => [s[0] / s[3], s[1] / s[3], s[2] / s[3]].map(|v| v as u8),
                (_, Some(f)) => sample(f, ox, oy, columns, rows),
                _ => [0; 3],
            };
            if let Some(px) = rgba.get_mut(cell * 4..cell * 4 + 3) {
                for ((o, b), f) in px.iter_mut().zip(bg).zip(fg) {
                    *o = (f32::from(b) + (f32::from(f) - f32::from(b)) * cover).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    Some(Bitmap { width: columns as u32, height: rows as u32, rgba })
}

fn library(chunks: &[&[u8]]) -> Option<Vec<Symbol>> {
    let (first, rest) = chunks.split_first()?;
    jb2::decode(first, &mut || library(rest), &mut ())
}

fn sample(image: &Bitmap, ox: usize, oy: usize, columns: usize, rows: usize) -> [u8; 3] {
    let (w, h) = (image.width as usize, image.height as usize);
    let x = ((2 * ox + 1) * w / (2 * columns.max(1))).min(w.saturating_sub(1));
    let y = ((2 * oy + 1) * h / (2 * rows.max(1))).min(h.saturating_sub(1));
    let at = (y * w + x) * 4;
    match image.rgba.get(at..at + 3) {
        Some(&[r, g, b]) => [r, g, b],
        _ => [255; 3],
    }
}

fn palette(data: &[u8]) -> Option<Palette> {
    let version = *data.first()?;
    let count = usize::from(u16::from_be_bytes([*data.get(1)?, *data.get(2)?]));
    if count == 0 {
        return None;
    }
    let colors = data.get(3..3 + count * 3)?.as_chunks::<3>().0.iter().map(|c| [c[2], c[1], c[0]]).collect();
    let mut blits = Vec::new();
    if version & 0x80 != 0 {
        let at = 3 + count * 3;
        let size = data.get(at..at + 3)?.iter().fold(0usize, |acc, &b| acc << 8 | usize::from(b));
        let raw = bzz::decode(data.get(at + 3..)?, size.checked_mul(2)?)?;
        blits = raw.as_chunks::<2>().0.iter().map(|p| u16::from_be_bytes([p[0], p[1]])).collect();
    }
    Some(Palette { colors, blits })
}

fn foreground(page: &Form) -> Option<Bitmap> {
    let chunks: Vec<&[u8]> = page.all(b"FG44").collect();
    if chunks.is_empty() {
        return None;
    }
    iw44::decode(&chunks, TARGET)
}

fn background(page: &Form) -> Option<Bitmap> {
    let chunks: Vec<&[u8]> = page.all(b"BG44").collect();
    if !chunks.is_empty() {
        return iw44::decode(&chunks, TARGET);
    }
    crate::picture::decode(page.first(b"BGjp")?, TARGET)
}
