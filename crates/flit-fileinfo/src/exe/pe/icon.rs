use super::{u16le, u32le};
use crate::picture::premultiply;
use flit_core::ui::Bitmap;

const MAX_SIDE: u32 = 1024;
const MAX_MEMBERS: usize = 64;

#[derive(Clone, Copy)]
pub(super) struct Member {
    pub(super) width: u32,
    pub(super) bits: u16,
    pub(super) id: u16,
}

pub(super) fn group(dir: &[u8]) -> Vec<Member> {
    if u16le(dir, 0) != Some(0) || u16le(dir, 2) != Some(1) {
        return Vec::new();
    }
    let count = usize::from(u16le(dir, 4).unwrap_or(0)).min(MAX_MEMBERS);
    dir.get(6..)
        .unwrap_or_default()
        .as_chunks::<14>()
        .0
        .iter()
        .take(count)
        .filter_map(|e| {
            let width = match *e.first()? {
                0 => 256,
                w => u32::from(w),
            };
            let colors = *e.get(2)?;
            let bits = match u16le(e, 6)? {
                0 if colors > 0 => colors.next_power_of_two().trailing_zeros() as u16,
                b => b,
            };
            Some(Member { width, bits, id: u16le(e, 12)? })
        })
        .collect()
}

pub(super) fn dib(data: &[u8]) -> Option<Bitmap> {
    let header = u32le(data, 0)? as usize;
    if !(40..=124).contains(&header) {
        return None;
    }
    let width = i32::from_le_bytes(data.get(4..8)?.try_into().ok()?);
    let doubled = i32::from_le_bytes(data.get(8..12)?.try_into().ok()?);
    let bits = u16le(data, 14)?;
    let compression = u32le(data, 16)?;
    let used = u32le(data, 32)?;
    let w = u32::try_from(width).ok().filter(|w| (1..=MAX_SIDE).contains(w))?;
    let h = doubled.unsigned_abs() / 2;
    if !(1..=MAX_SIDE).contains(&h) || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
        return None;
    }
    let masks = match compression {
        0 => 0,
        3 if matches!(bits, 16 | 32) => {
            if header == 40 {
                12
            } else {
                0
            }
        }
        _ => return None,
    };
    let palette_len = if bits <= 8 {
        let full = 1usize << bits;
        if used == 0 {
            full
        } else {
            (used as usize).min(full)
        }
    } else {
        0
    };
    let palette_at = header + masks;
    let palette = data.get(palette_at..palette_at + palette_len * 4)?;
    let pixels_at = palette_at + palette_len * 4;
    let (wu, hu) = (w as usize, h as usize);
    let stride = (wu * usize::from(bits)).div_ceil(32) * 4;
    let pixels = data.get(pixels_at..pixels_at + stride * hu)?;
    let mask_stride = wu.div_ceil(32) * 4;
    let mask = data.get(pixels_at + stride * hu..pixels_at + stride * hu + mask_stride * hu);
    let top_down = doubled < 0;
    let mut rgba = vec![0u8; wu * hu * 4];
    let mut alpha_seen = false;
    for y in 0..hu {
        let src_row = if top_down { y } else { hu - 1 - y };
        let row = pixels.get(src_row * stride..(src_row + 1) * stride)?;
        for x in 0..wu {
            let [b, g, r, a] = pixel(row, x, bits, palette)?;
            alpha_seen |= bits == 32 && a != 0;
            let at = (y * wu + x) * 4;
            rgba.get_mut(at..at + 4)?.copy_from_slice(&[r, g, b, a]);
        }
    }
    let use_mask = bits != 32 || !alpha_seen;
    for y in 0..hu {
        let src_row = if top_down { y } else { hu - 1 - y };
        let mask_row = mask.and_then(|m| m.get(src_row * mask_stride..(src_row + 1) * mask_stride));
        for x in 0..wu {
            let at = (y * wu + x) * 4;
            let px = rgba.get_mut(at..at + 4)?;
            let alpha = if use_mask {
                let transparent = mask_row.and_then(|m| m.get(x / 8)).is_some_and(|byte| byte & (0x80 >> (x % 8)) != 0);
                if transparent {
                    0
                } else {
                    255
                }
            } else {
                *px.get(3)?
            };
            let out = premultiply([*px.first()?, *px.get(1)?, *px.get(2)?, alpha]);
            px.copy_from_slice(&out);
        }
    }
    Some(Bitmap { width: w, height: h, rgba })
}

fn pixel(row: &[u8], x: usize, bits: u16, palette: &[u8]) -> Option<[u8; 4]> {
    let indexed = |index: usize| -> Option<[u8; 4]> { Some(palette.get(index * 4..index * 4 + 3).map_or([0, 0, 0, 255], |c| [c[0], c[1], c[2], 255])) };
    match bits {
        32 => {
            let p = row.get(x * 4..x * 4 + 4)?;
            Some([*p.first()?, *p.get(1)?, *p.get(2)?, *p.get(3)?])
        }
        24 => {
            let p = row.get(x * 3..x * 3 + 3)?;
            Some([*p.first()?, *p.get(1)?, *p.get(2)?, 255])
        }
        16 => {
            let v = u16le(row, x * 2)?;
            let expand = |c: u16| ((c << 3) | (c >> 2)) as u8;
            Some([expand(v & 31), expand((v >> 5) & 31), expand((v >> 10) & 31), 255])
        }
        8 => indexed(usize::from(*row.get(x)?)),
        4 => {
            let byte = *row.get(x / 2)?;
            indexed(usize::from(if x.is_multiple_of(2) { byte >> 4 } else { byte & 15 }))
        }
        _ => {
            let byte = *row.get(x / 8)?;
            indexed(usize::from((byte >> (7 - x % 8)) & 1))
        }
    }
}
