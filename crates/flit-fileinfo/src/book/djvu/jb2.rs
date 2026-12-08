use super::zp::Zp;

const LIMIT: i32 = 262_142;
const ROOTS: usize = 16;
const MAX_NODES: usize = 1 << 20;
const MAX_RECORDS: usize = 1 << 18;
const MAX_SYMBOL_PIXELS: usize = 16 << 20;
const MAX_WORK: usize = 32 << 20;
const MAX_BLIT: usize = 64 << 20;
const MAX_LIBRARY: usize = 64 << 20;
const MAX_OVERRUN: usize = 4;

const RECORD: usize = 0;
const IMAGE: usize = 1;
const WIDTH: usize = 2;
const HEIGHT: usize = 3;
const DICTIONARY: usize = 4;
const INDEX: usize = 5;
const WIDTH_DIFF: usize = 6;
const HEIGHT_DIFF: usize = 7;
const LINE_X: usize = 8;
const LINE_Y: usize = 9;
const SAME_X: usize = 10;
const SAME_Y: usize = 11;
const LEFT: usize = 12;
const TOP: usize = 13;
const COMMENT: usize = 14;
const OCTET: usize = 15;

#[derive(Clone, Default, Debug)]
pub(super) struct Symbol {
    pub width: usize,
    pub height: usize,
    pub bits: Vec<u8>,
}

impl Symbol {
    fn at(&self, x: i64, y: i64) -> u32 {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return 0;
        }
        self.bits.get(y as usize * self.width + x as usize).map_or(0, |&b| u32::from(b))
    }

    fn crop(self) -> Symbol {
        let (mut left, mut right, mut bottom, mut top) = (usize::MAX, 0, usize::MAX, 0);
        for (y, row) in self.bits.chunks(self.width.max(1)).enumerate() {
            let Some(first) = row.iter().position(|&b| b != 0) else { continue };
            let last = row.iter().rposition(|&b| b != 0).unwrap_or(first);
            left = left.min(first);
            right = right.max(last);
            bottom = bottom.min(y);
            top = top.max(y);
        }
        if left == usize::MAX {
            return Symbol::default();
        }
        if left == 0 && bottom == 0 && right + 1 == self.width && top + 1 == self.height {
            return self;
        }
        let width = right + 1 - left;
        let mut bits = Vec::with_capacity(width * (top + 1 - bottom));
        for y in bottom..=top {
            let start = y * self.width + left;
            bits.extend_from_slice(self.bits.get(start..start + width).unwrap_or_default());
        }
        Symbol { width, height: top + 1 - bottom, bits }
    }

    fn pixels(&self) -> usize {
        self.width * self.height
    }
}

pub(super) trait Canvas {
    fn start(&mut self, width: usize, height: usize) -> bool;
    fn blit(&mut self, symbol: &Symbol, x: i64, y: i64);
}

impl Canvas for () {
    fn start(&mut self, _width: usize, _height: usize) -> bool {
        true
    }

    fn blit(&mut self, _symbol: &Symbol, _x: i64, _y: i64) {}
}

struct Layout {
    first_left: i64,
    first_bottom: i64,
    last_right: i64,
    baseline: [i64; 3],
    slot: usize,
}

impl Layout {
    fn median(&self) -> i64 {
        let [a, b, c] = self.baseline;
        a.max(b).min(a.min(b).max(c))
    }

    fn add(&mut self, y: i64) {
        self.slot = (self.slot + 1) % 3;
        if let Some(v) = self.baseline.get_mut(self.slot) {
            *v = y;
        }
    }
}

struct Decoder<'a> {
    zp: Zp<'a>,
    ctx: Vec<u8>,
    kids: Vec<[u32; 2]>,
    direct: [u8; 1024],
    refine: [u8; 2048],
    offset: u8,
    work: usize,
    blitted: usize,
    stored: usize,
}

impl Decoder<'_> {
    fn reset(&mut self) {
        self.ctx.clear();
        self.ctx.resize(ROOTS, 0);
        self.kids.clear();
        self.kids.resize(ROOTS, [0, 0]);
    }

    fn child(&mut self, node: usize, right: bool) -> Option<usize> {
        let next = self.kids.get(node)?[usize::from(right)] as usize;
        if next != 0 {
            return Some(next);
        }
        let fresh = self.ctx.len();
        if fresh >= MAX_NODES {
            return None;
        }
        self.ctx.push(0);
        self.kids.push([0, 0]);
        if let Some(k) = self.kids.get_mut(node) {
            k[usize::from(right)] = fresh as u32;
        }
        Some(fresh)
    }

    fn num(&mut self, root: usize, low: i32, high: i32) -> Option<i64> {
        if low > high {
            return None;
        }
        let (mut low, mut high) = (i64::from(low), i64::from(high));
        let mut negative = false;
        let mut cutoff = 0i64;
        let mut phase = 1;
        let mut range = i64::MAX;
        let mut node = root;
        for _ in 0..96 {
            if range == 1 {
                return Some(if negative { -cutoff - 1 } else { cutoff });
            }
            let decision = if low >= cutoff {
                true
            } else if high >= cutoff {
                let ctx = self.ctx.get_mut(node)?;
                self.zp.bit(ctx)
            } else {
                false
            };
            node = self.child(node, decision)?;
            match phase {
                1 => {
                    negative = !decision;
                    if negative {
                        (low, high) = (-high - 1, -low - 1);
                    }
                    phase = 2;
                    cutoff = 1;
                }
                2 => {
                    if decision {
                        cutoff = cutoff * 2 + 1;
                    } else {
                        phase = 3;
                        range = (cutoff + 1) / 2;
                        if range == 1 {
                            cutoff = 0;
                        } else {
                            cutoff -= range / 2;
                        }
                    }
                }
                _ => {
                    range /= 2;
                    if range != 1 {
                        cutoff += if decision { range / 2 } else { -(range / 2) };
                    } else if !decision {
                        cutoff -= 1;
                    }
                }
            }
        }
        None
    }

    fn budget(&mut self, pixels: usize) -> Option<()> {
        self.work = self.work.saturating_add(pixels);
        (pixels <= MAX_SYMBOL_PIXELS && self.work <= MAX_WORK && self.zp.overrun() <= MAX_OVERRUN).then_some(())
    }

    fn direct(&mut self) -> Option<Symbol> {
        let width = self.num(WIDTH, 0, LIMIT)? as usize;
        let height = self.num(HEIGHT, 0, LIMIT)? as usize;
        self.budget(width * height)?;
        let mut bits = vec![0u8; width * height];
        for y in (0..height).rev() {
            let (below, above) = bits.split_at_mut((y + 1) * width);
            let row = below.get_mut(y * width..)?;
            let one = above.get(..width).unwrap_or_default();
            let two = above.get(width..2 * width).unwrap_or_default();
            let at = |r: &[u8], x: usize| r.get(x).map_or(0, |&b| u32::from(b));
            let mut r2 = at(two, 0) << 1 | at(two, 1);
            let mut r1 = at(one, 0) << 2 | at(one, 1) << 1 | at(one, 2);
            let mut r0 = 0u32;
            for x in 0..width {
                let idx = ((r2 << 7) | (r1 << 2) | r0) as usize & 1023;
                let bit = self.direct.get_mut(idx).is_some_and(|c| self.zp.bit(c));
                if let Some(p) = row.get_mut(x) {
                    *p = u8::from(bit);
                }
                r2 = ((r2 << 1) & 7) | at(two, x + 2);
                r1 = ((r1 << 1) & 31) | at(one, x + 3);
                r0 = ((r0 << 1) & 3) | u32::from(bit);
            }
            if self.zp.overrun() > MAX_OVERRUN {
                return None;
            }
        }
        Some(Symbol { width, height, bits })
    }

    fn refined(&mut self, base: &Symbol) -> Option<Symbol> {
        let width = base.width as i64 + self.num(WIDTH_DIFF, -LIMIT - 1, LIMIT)?;
        let height = base.height as i64 + self.num(HEIGHT_DIFF, -LIMIT - 1, LIMIT)?;
        if width < 0 || height < 0 || width > i64::from(LIMIT) || height > i64::from(LIMIT) {
            return None;
        }
        let (w, h) = (width as usize, height as usize);
        self.budget(w * h)?;
        let mut bits = vec![0u8; w * h];
        let shift_y = ((base.height as i64 - 1) >> 1) - ((height - 1) >> 1);
        let shift_x = ((base.width as i64 - 1) >> 1) - ((width - 1) >> 1);
        for y in (0..h).rev() {
            let (below, above) = bits.split_at_mut((y + 1) * w);
            let row = below.get_mut(y * w..)?;
            let one = above.get(..w).unwrap_or_default();
            let at = |x: usize| one.get(x).map_or(0, |&b| u32::from(b));
            let my = y as i64 + shift_y;
            let mut c1 = at(0) << 1 | at(1);
            let mut m1 = base.at(shift_x - 1, my) << 2 | base.at(shift_x, my) << 1 | base.at(shift_x + 1, my);
            let mut m0 = base.at(shift_x - 1, my - 1) << 2 | base.at(shift_x, my - 1) << 1 | base.at(shift_x + 1, my - 1);
            let mut c0 = 0u32;
            for x in 0..w {
                let mx = x as i64 + shift_x;
                let m2 = base.at(mx, my + 1);
                let idx = ((c1 << 8) | (c0 << 7) | (m2 << 6) | (m1 << 3) | m0) as usize & 2047;
                let bit = self.refine.get_mut(idx).is_some_and(|c| self.zp.bit(c));
                if let Some(p) = row.get_mut(x) {
                    *p = u8::from(bit);
                }
                c1 = ((c1 << 1) & 7) | at(x + 2);
                c0 = u32::from(bit);
                m1 = ((m1 << 1) & 7) | base.at(mx + 2, my);
                m0 = ((m0 << 1) & 7) | base.at(mx + 2, my - 1);
            }
            if self.zp.overrun() > MAX_OVERRUN {
                return None;
            }
        }
        Some(Symbol { width: w, height: h, bits })
    }

    fn place(&mut self, layout: &mut Layout, symbol: &Symbol) -> Option<(i64, i64)> {
        let (w, h) = (symbol.width as i64, symbol.height as i64);
        let (x, y) = if self.zp.bit(&mut self.offset) {
            let dx = self.num(LINE_X, -LIMIT - 1, LIMIT)?;
            let dy = self.num(LINE_Y, -LIMIT - 1, LIMIT)?;
            let x = layout.first_left.checked_add(dx)?;
            let y = layout.first_bottom.checked_add(dy)?.checked_sub(h - 1)?;
            layout.first_left = x;
            layout.first_bottom = y;
            layout.baseline = [y; 3];
            (x, y)
        } else {
            let dx = self.num(SAME_X, -LIMIT - 1, LIMIT)?;
            let dy = self.num(SAME_Y, -LIMIT - 1, LIMIT)?;
            (layout.last_right.checked_add(dx)?, layout.median().checked_add(dy)?)
        };
        layout.add(y);
        layout.last_right = x.checked_add(w - 1)?;
        Some((x, y))
    }

    fn blit(&mut self, canvas: &mut impl Canvas, symbol: &Symbol, x: i64, y: i64) -> Option<()> {
        self.blitted = self.blitted.saturating_add(symbol.pixels().max(1));
        if self.blitted > MAX_BLIT {
            return None;
        }
        canvas.blit(symbol, x, y);
        Some(())
    }

    fn keep(&mut self, library: &mut Vec<Symbol>, symbol: Symbol) -> Option<()> {
        let symbol = symbol.crop();
        self.stored = self.stored.saturating_add(symbol.pixels());
        if self.stored > MAX_LIBRARY || library.len() > LIMIT as usize {
            return None;
        }
        library.push(symbol);
        Some(())
    }

    fn index(&mut self, library: &[Symbol]) -> Option<usize> {
        let last = i32::try_from(library.len()).ok()?.checked_sub(1)?;
        Some(self.num(INDEX, 0, last)? as usize)
    }
}

pub(super) fn decode(data: &[u8], inherit: &mut dyn FnMut() -> Option<Vec<Symbol>>, canvas: &mut impl Canvas) -> Option<Vec<Symbol>> {
    let mut d = Decoder { zp: Zp::new(data), ctx: Vec::new(), kids: Vec::new(), direct: [0; 1024], refine: [0; 2048], offset: 0, work: 0, blitted: 0, stored: 0 };
    d.reset();
    let mut library = Vec::new();
    let mut kind = d.num(RECORD, 0, 11)?;
    if kind == 9 {
        let count = d.num(DICTIONARY, 0, LIMIT)? as usize;
        if count > 0 {
            library = inherit()?;
            if library.len() < count {
                return None;
            }
            library.truncate(count);
            d.stored = library.iter().map(Symbol::pixels).sum();
        }
        kind = d.num(RECORD, 0, 11)?;
    }
    if kind != 0 {
        return None;
    }
    let width = d.num(IMAGE, 0, LIMIT)?;
    let height = d.num(IMAGE, 0, LIMIT)?;
    let mut flag = 0u8;
    if d.zp.bit(&mut flag) || !canvas.start(width as usize, height as usize) {
        return None;
    }
    let mut layout = Layout { first_left: -1, first_bottom: height - 1, last_right: 0, baseline: [0; 3], slot: 2 };
    for _ in 0..MAX_RECORDS {
        if d.zp.overrun() > MAX_OVERRUN {
            return None;
        }
        match d.num(RECORD, 0, 11)? {
            kind @ 1..=3 => {
                let symbol = d.direct()?;
                if kind != 2 {
                    let (x, y) = d.place(&mut layout, &symbol)?;
                    d.blit(canvas, &symbol, x, y)?;
                }
                if kind != 3 {
                    d.keep(&mut library, symbol)?;
                }
            }
            kind @ 4..=6 => {
                let index = d.index(&library)?;
                let symbol = d.refined(library.get(index)?)?;
                if kind != 5 {
                    let (x, y) = d.place(&mut layout, &symbol)?;
                    d.blit(canvas, &symbol, x, y)?;
                }
                if kind != 6 {
                    d.keep(&mut library, symbol)?;
                }
            }
            7 => {
                let index = d.index(&library)?;
                let symbol = library.get(index)?;
                let (x, y) = d.place(&mut layout, symbol)?;
                d.blit(canvas, symbol, x, y)?;
            }
            8 => {
                let symbol = d.direct()?;
                let left = d.num(LEFT, 1, i32::try_from(width).ok()?)?;
                let top = d.num(TOP, 1, i32::try_from(height).ok()?)?;
                d.blit(canvas, &symbol, left - 1, top - symbol.height as i64)?;
            }
            9 => d.reset(),
            10 => {
                let length = d.num(COMMENT, 0, LIMIT)? as usize;
                d.budget(length.saturating_mul(16))?;
                for _ in 0..length {
                    d.num(OCTET, 0, 255)?;
                }
            }
            11 => return (d.zp.overrun() <= MAX_OVERRUN).then_some(library),
            _ => return None,
        }
    }
    None
}
