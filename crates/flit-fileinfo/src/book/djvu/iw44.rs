use super::zp::{Coder, Zp};
use flit_core::ui::Bitmap;

const BUCKETS: [(usize, usize); 10] = [(0, 0), (1, 1), (2, 2), (3, 3), (4, 7), (8, 11), (12, 15), (16, 31), (32, 47), (48, 63)];
const LO: [u32; 16] = [0x4000, 0x8000, 0x8000, 0x10000, 0x10000, 0x10000, 0x10000, 0x10000, 0x10000, 0x10000, 0x10000, 0x10000, 0x20000, 0x20000, 0x20000, 0x20000];
const HI: [u32; 10] = [0, 0x20000, 0x20000, 0x40000, 0x40000, 0x40000, 0x80000, 0x40000, 0x40000, 0x80000];
const UNKNOWN: u8 = 1;
const ACTIVE: u8 = 2;
const NEW: u8 = 4;
const MAX_STATE_BYTES: usize = 64 << 20;
const MAX_WORK: usize = 4_000_000;
const MAX_OVERRUN: usize = 64;
const MAX_CHUNKS: usize = 64;

struct Plane {
    keep: usize,
    values: Vec<i16>,
    marks: Vec<u8>,
    lo: [u32; 16],
    hi: [u32; 10],
    band: usize,
    root: u8,
    bucket: [u8; 80],
    start: [u8; 16],
    refine: u8,
}

fn row(i: usize) -> usize {
    ((i >> 1) & 1) << 4 | ((i >> 3) & 1) << 3 | ((i >> 5) & 1) << 2 | ((i >> 7) & 1) << 1 | ((i >> 9) & 1)
}

fn col(i: usize) -> usize {
    (i & 1) << 4 | ((i >> 2) & 1) << 3 | ((i >> 4) & 1) << 2 | ((i >> 6) & 1) << 1 | ((i >> 8) & 1)
}

impl Plane {
    fn new(blocks: usize, keep: usize) -> Plane {
        Plane { keep, values: vec![0; blocks * keep], marks: vec![0; blocks * (1024 - keep)], lo: LO, hi: HI, band: 0, root: 0, bucket: [0; 80], start: [0; 16], refine: 0 }
    }

    fn nonzero(&self, block: usize, i: usize) -> bool {
        if i < self.keep {
            self.values.get(block * self.keep + i).is_some_and(|&v| v != 0)
        } else {
            self.marks.get(block * (1024 - self.keep) + i - self.keep).is_some_and(|&m| m != 0)
        }
    }

    fn step(&self, band: usize, j: usize) -> u32 {
        if band == 0 {
            self.lo[j & 15]
        } else {
            self.hi[band]
        }
    }

    fn slice(&mut self, zp: &mut impl Coder, blocks: usize) {
        let band = self.band;
        let live = |q: u32| q > 0 && q < 0x8000;
        let null = if band == 0 { !self.lo.iter().any(|&q| live(q)) } else { !live(self.hi[band]) };
        if !null {
            for block in 0..blocks {
                self.block(zp, block, band);
            }
        }
        self.hi[band] >>= 1;
        if band == 0 {
            self.lo.iter_mut().for_each(|q| *q >>= 1);
        }
        self.band = (band + 1) % 10;
    }

    fn block(&mut self, zp: &mut impl Coder, block: usize, band: usize) {
        let (from, to) = BUCKETS[band];
        let count = to - from + 1;
        let mut coef = [[0u8; 16]; 16];
        let mut state = [0u8; 16];
        let mut all = 0u8;
        for (k, (flags, st)) in coef.iter_mut().zip(state.iter_mut()).enumerate().take(count) {
            for (j, slot) in flags.iter_mut().enumerate() {
                let step = self.step(band, j);
                let flag = if step == 0 || step >= 0x8000 {
                    0
                } else if self.nonzero(block, (from + k) * 16 + j) {
                    ACTIVE
                } else {
                    UNKNOWN
                };
                *slot = flag;
                *st |= flag;
            }
            all |= *st;
        }
        let open = count < 16 || all & ACTIVE != 0 || (all & UNKNOWN != 0 && zp.bit(&mut self.root));
        if open {
            for (k, st) in state.iter_mut().enumerate().take(count) {
                if *st & UNKNOWN == 0 {
                    continue;
                }
                let mut ctx = 0usize;
                if band > 0 {
                    let t = 4 * (from + k);
                    ctx = (t..t + 4).filter(|&i| self.nonzero(block, i)).count().min(3);
                }
                if all & ACTIVE != 0 {
                    ctx |= 4;
                }
                if self.bucket.get_mut(band * 8 + ctx).is_some_and(|c| zp.bit(c)) {
                    *st |= NEW;
                }
            }
            for (k, (flags, &st)) in coef.iter().zip(state.iter()).enumerate().take(count) {
                if st & NEW == 0 {
                    continue;
                }
                let shift = if st & ACTIVE != 0 { 8 } else { 0 };
                let mut pending = flags.iter().filter(|&&f| f & UNKNOWN != 0).count();
                for (j, &flag) in flags.iter().enumerate() {
                    if flag & UNKNOWN == 0 {
                        continue;
                    }
                    if zp.bit(&mut self.start[shift + pending.min(7)]) {
                        let negative = zp.raw_iw();
                        pending = 0;
                        let s = self.step(band, j) as i32;
                        let magnitude = s + (s >> 1) - (s >> 3);
                        self.set(block, (from + k) * 16 + j, if negative { -magnitude } else { magnitude });
                    }
                    pending = pending.saturating_sub(1);
                }
            }
        }
        if all & ACTIVE == 0 {
            return;
        }
        for (k, flags) in coef.iter().enumerate().take(count) {
            for (j, &flag) in flags.iter().enumerate() {
                if flag & ACTIVE == 0 {
                    continue;
                }
                let i = (from + k) * 16 + j;
                let s = self.step(band, j) as i32;
                if i < self.keep {
                    let at = block * self.keep + i;
                    let Some(&v) = self.values.get(at) else { continue };
                    let mut a = i32::from(v).abs();
                    let up = if a <= 3 * s {
                        a += s >> 2;
                        zp.bit(&mut self.refine)
                    } else {
                        zp.raw_iw()
                    };
                    a = if up { a + (s >> 1) } else { a - s + (s >> 1) };
                    let a = a.clamp(0, i32::from(i16::MAX));
                    if let Some(slot) = self.values.get_mut(at) {
                        *slot = if v < 0 { -a } else { a } as i16;
                    }
                } else {
                    let at = block * (1024 - self.keep) + i - self.keep;
                    let Some(&m) = self.marks.get(at) else { continue };
                    if m == 1 {
                        zp.bit(&mut self.refine);
                        if let Some(slot) = self.marks.get_mut(at) {
                            *slot = 2;
                        }
                    } else {
                        zp.raw_iw();
                    }
                }
            }
        }
    }

    fn set(&mut self, block: usize, i: usize, value: i32) {
        if i < self.keep {
            if let Some(slot) = self.values.get_mut(block * self.keep + i) {
                *slot = value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            }
        } else if let Some(slot) = self.marks.get_mut(block * (1024 - self.keep) + i - self.keep) {
            *slot = 1;
        }
    }

    fn reconstruct(&self, w: usize, h: usize, level: u32) -> Vec<i32> {
        let scale = 1usize << level;
        let (rw, rh) = (w.div_ceil(scale), h.div_ceil(scale));
        let side = 32 >> level;
        let across = w.div_ceil(32).max(1);
        let mut out = vec![0i32; rw * rh];
        for (block, values) in self.values.chunks_exact(self.keep.max(1)).enumerate() {
            let (bx, by) = (block % across, block / across);
            for (i, &v) in values.iter().enumerate() {
                if v == 0 {
                    continue;
                }
                let (x, y) = (bx * side + (col(i) >> level), by * side + (row(i) >> level));
                if x < rw && y < rh {
                    if let Some(slot) = out.get_mut(y * rw + x) {
                        *slot = i32::from(v);
                    }
                }
            }
        }
        let mut s = 16 >> level;
        let mut line = Vec::new();
        while s >= 1 {
            for x in (0..rw).step_by(s) {
                line.clear();
                line.extend((0..rh).step_by(s).map(|y| out.get(y * rw + x).copied().unwrap_or(0)));
                lift(&mut line);
                for (k, &v) in line.iter().enumerate() {
                    if let Some(slot) = out.get_mut(k * s * rw + x) {
                        *slot = v;
                    }
                }
            }
            for y in (0..rh).step_by(s) {
                line.clear();
                line.extend((0..rw).step_by(s).map(|x| out.get(y * rw + x).copied().unwrap_or(0)));
                lift(&mut line);
                for (k, &v) in line.iter().enumerate() {
                    if let Some(slot) = out.get_mut(y * rw + k * s) {
                        *slot = v;
                    }
                }
            }
            s >>= 1;
        }
        out.iter_mut().for_each(|v| *v = ((*v + 32) >> 6).clamp(-128, 127));
        out
    }
}

fn lift(c: &mut [i32]) {
    let n = c.len();
    let at = |c: &[i32], k: usize, back: usize, ahead: usize| -> i32 {
        let i = (k + ahead).checked_sub(back);
        i.and_then(|i| c.get(i)).copied().unwrap_or(0)
    };
    for k in (0..n).step_by(2) {
        let delta = (9 * (at(c, k, 1, 0) + at(c, k, 0, 1)) - (at(c, k, 3, 0) + at(c, k, 0, 3)) + 16) >> 5;
        c[k] -= delta;
    }
    for k in (1..n).step_by(2) {
        let delta = if k >= 3 && k + 3 < n {
            (9 * (at(c, k, 1, 0) + at(c, k, 0, 1)) - (at(c, k, 3, 0) + at(c, k, 0, 3)) + 8) >> 4
        } else if k + 1 < n {
            (at(c, k, 1, 0) + at(c, k, 0, 1) + 1) >> 1
        } else {
            at(c, k, 1, 0)
        };
        c[k] += delta;
    }
}

pub(super) fn decode(chunks: &[&[u8]], target: u32) -> Option<Bitmap> {
    decode_with(chunks, target, Zp::new)
}

pub(super) fn decode_with<'a, C: Coder>(chunks: &[&'a [u8]], target: u32, mut coder: impl FnMut(&'a [u8]) -> C) -> Option<Bitmap> {
    let first = chunks.first()?;
    if *first.first()? != 0 {
        return None;
    }
    let header = first.get(2..9)?;
    let color = header[0] & 0x80 == 0;
    let w = usize::from(u16::from_be_bytes([header[2], header[3]]));
    let h = usize::from(u16::from_be_bytes([header[4], header[5]]));
    let delay = if header[1] >= 2 { usize::from(header[6] & 0x7f) } else { 0 };
    if w == 0 || h == 0 {
        return None;
    }
    let mut level = 0u32;
    while level < 4 && target > 0 && (w.max(h) >> (level + 1)) >= target as usize {
        level += 1;
    }
    let blocks = w.div_ceil(32) * h.div_ceil(32);
    let count = if color { 3 } else { 1 };
    let keep = 1024 >> (2 * level);
    if blocks.checked_mul(count * (keep * 2 + 1024 - keep))? > MAX_STATE_BYTES {
        return None;
    }
    let mut planes: Vec<Plane> = (0..count).map(|_| Plane::new(blocks, keep)).collect();
    let mut decoded = 0usize;
    let mut work = 0usize;
    let mut serial = 0u8;
    for (n, &chunk) in chunks.iter().take(MAX_CHUNKS).enumerate() {
        if chunk.first() != Some(&serial) {
            break;
        }
        let slices = usize::from(*chunk.get(1)?);
        let payload = chunk.get(if n == 0 { 9 } else { 2 }..).unwrap_or_default();
        let mut zp = coder(payload);
        for _ in 0..slices {
            work += blocks * count;
            if work > MAX_WORK || zp.overrun() > MAX_OVERRUN {
                break;
            }
            decoded += 1;
            let (luma, chroma) = planes.split_at_mut(1);
            if let Some(y) = luma.first_mut() {
                y.slice(&mut zp, blocks);
            }
            if decoded > delay {
                for p in chroma.iter_mut() {
                    p.slice(&mut zp, blocks);
                }
            }
        }
        if work > MAX_WORK || zp.overrun() > MAX_OVERRUN {
            break;
        }
        serial = serial.wrapping_add(1);
    }
    if decoded == 0 {
        return None;
    }
    let (rw, rh) = (w.div_ceil(1 << level), h.div_ceil(1 << level));
    let planes: Vec<Vec<i32>> = planes.iter().map(|p| p.reconstruct(w, h, level)).collect();
    let mut rgba = vec![255u8; rw * rh * 4];
    for y in 0..rh {
        let out_row = rh - 1 - y;
        for x in 0..rw {
            let i = y * rw + x;
            let l = planes.first().and_then(|p| p.get(i)).copied().unwrap_or(0);
            let px = match (planes.get(1).and_then(|p| p.get(i)), planes.get(2).and_then(|p| p.get(i))) {
                (Some(&b), Some(&r)) => {
                    let y = l + 128;
                    [y + r + (r >> 1), y - (b >> 2) - ((r + (r >> 1)) >> 1), y + b + (b >> 1) + (b >> 2)]
                }
                _ => [127 - l; 3],
            };
            let d = (out_row * rw + x) * 4;
            if let Some(dst) = rgba.get_mut(d..d + 3) {
                for (o, v) in dst.iter_mut().zip(px) {
                    *o = v.clamp(0, 255) as u8;
                }
            }
        }
    }
    Some(Bitmap { width: rw as u32, height: rh as u32, rgba })
}
