use super::zp::Zp;

const MAX_BLOCK: usize = 4096 * 1024;
const MAX_OVERRUN: usize = 64;
const LEVELS: [(u32, usize, usize); 7] = [(1, 2, 6), (2, 4, 8), (3, 8, 12), (4, 16, 20), (5, 32, 36), (6, 64, 68), (7, 128, 132)];

pub(super) fn decode(data: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut zp = Zp::new(data);
    let mut ctx = [0u8; 262];
    let mut out = Vec::new();
    loop {
        let mut size = 0usize;
        for _ in 0..24 {
            size = (size << 1) | usize::from(zp.raw_bzz());
        }
        if size == 0 {
            return Some(out);
        }
        if size > MAX_BLOCK + 1 || size - 1 > limit.saturating_sub(out.len()) || zp.overrun() > MAX_OVERRUN {
            return None;
        }
        block(&mut zp, &mut ctx, size, &mut out)?;
    }
}

fn binary(zp: &mut Zp, ctx: &mut [u8; 262], offset: usize, bits: u32) -> usize {
    let mut n = 1usize;
    while n < 1 << bits {
        let bit = ctx.get_mut(offset + n - 1).is_some_and(|c| zp.bit(c));
        n = (n << 1) | usize::from(bit);
    }
    n - (1 << bits)
}

fn symbol(zp: &mut Zp, ctx: &mut [u8; 262], previous: usize) -> usize {
    let first = previous.min(2);
    if zp.bit(&mut ctx[first]) {
        return 0;
    }
    if zp.bit(&mut ctx[first + 3]) {
        return 1;
    }
    for (bits, base, at) in LEVELS {
        if zp.bit(&mut ctx[at]) {
            return base + binary(zp, ctx, at + 1, bits);
        }
    }
    256
}

fn block(zp: &mut Zp, ctx: &mut [u8; 262], size: usize, out: &mut Vec<u8>) -> Option<()> {
    let shift = if zp.raw_bzz() { 1 + u32::from(zp.raw_bzz()) } else { 0 };
    let mut mtf: [u8; 256] = core::array::from_fn(|i| i as u8);
    let mut freq = [0u64; 4];
    let mut add: u64 = 4;
    let mut previous = 3usize;
    let mut marker = None;
    let mut data = vec![0u8; size];
    for (i, slot) in data.iter_mut().enumerate() {
        if i & 0xfff == 0 && zp.overrun() > MAX_OVERRUN {
            return None;
        }
        let no = symbol(zp, ctx, previous);
        previous = no;
        if no >= 256 {
            if marker.is_some() {
                return None;
            }
            marker = Some(i);
            continue;
        }
        add += add >> shift;
        if add > 0x1000_0000 {
            add >>= 24;
            freq.iter_mut().for_each(|f| *f >>= 24);
        }
        let fc = add + freq.get(no).copied().unwrap_or(0);
        let value = mtf[no];
        *slot = value;
        let mut k = no;
        while k > 3 {
            mtf[k] = mtf[k - 1];
            k -= 1;
        }
        while k > 0 && fc >= freq[k - 1] {
            mtf[k] = mtf[k - 1];
            freq[k] = freq[k - 1];
            k -= 1;
        }
        mtf[k] = value;
        freq[k] = fc;
    }
    let marker = marker?;
    let mut count = [0u32; 256];
    let mut rank = vec![0u32; size];
    for (i, (&b, r)) in data.iter().zip(rank.iter_mut()).enumerate() {
        if i != marker {
            *r = count[usize::from(b)];
            count[usize::from(b)] += 1;
        }
    }
    let mut last = 1u32;
    for c in count.iter_mut() {
        let k = *c;
        *c = last;
        last += k;
    }
    if last as usize != size {
        return None;
    }
    let start = out.len();
    out.resize(start + size - 1, 0);
    let mut k = 0usize;
    for j in (0..size - 1).rev() {
        let b = *data.get(k)?;
        *out.get_mut(start + j)? = b;
        k = (count[usize::from(b)] + *rank.get(k)?) as usize;
    }
    (k == marker).then_some(())
}
