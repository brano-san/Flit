use super::{u32le, Image, DIR_DELAY_IMPORT, DIR_EXPORT};
use crate::{Found, Section};
use std::io::{Read, Seek};

const MAX_LIBRARIES: usize = 1024;
const MAX_THUNKS: usize = 1 << 16;
const MAX_EXPORTS: usize = 1 << 20;
const NAME_BYTES: usize = 512;

pub(super) fn list<R: Read + Seek>(img: &mut Image<'_, R>, index: usize) -> Vec<(String, usize)> {
    let Some(dir) = img.dir(index) else { return Vec::new() };
    let delayed = index == DIR_DELAY_IMPORT;
    let size = if delayed { 32 } else { 20 };
    let table = img.upto(dir.rva, size * MAX_LIBRARIES).unwrap_or_default();
    let mut out = Vec::new();
    for entry in table.chunks_exact(size) {
        if entry.iter().all(|&b| b == 0) {
            break;
        }
        let (name, thunks) = if delayed {
            let attributes = u32le(entry, 0).unwrap_or(0);
            let fix = |value: u32| if attributes & 1 == 0 { relative(img.image_base, value) } else { Some(value) };
            (u32le(entry, 4).and_then(fix), u32le(entry, 16).and_then(fix))
        } else {
            let lookup = u32le(entry, 0).filter(|&v| v != 0).or_else(|| u32le(entry, 16));
            (u32le(entry, 12), lookup)
        };
        let Some(name) = name.and_then(|rva| img.cstr(rva, NAME_BYTES)) else { continue };
        let count = thunks.filter(|&t| t != 0).map_or(0, |t| count(img, t));
        out.push((name, count));
    }
    out
}

fn relative(base: u64, va: u32) -> Option<u32> {
    u64::from(va).checked_sub(base).and_then(|r| u32::try_from(r).ok())
}

fn count<R: Read + Seek>(img: &mut Image<'_, R>, rva: u32) -> usize {
    let width = if img.pe64 { 8 } else { 4 };
    let mut total = 0;
    let mut at = rva;
    while total < MAX_THUNKS {
        let Some(chunk) = img.upto(at, 4096) else { break };
        let whole = chunk.len() / width * width;
        if whole == 0 {
            break;
        }
        for slot in chunk.get(..whole).unwrap_or_default().chunks_exact(width) {
            if slot.iter().all(|&b| b == 0) {
                return total;
            }
            total += 1;
        }
        let Some(next) = u32::try_from(whole).ok().and_then(|w| at.checked_add(w)) else { break };
        at = next;
    }
    total
}

pub(super) fn exports<R: Read + Seek>(img: &mut Image<'_, R>, found: &mut Found) {
    let Some(dir) = img.dir(DIR_EXPORT) else { return };
    let Some(table) = img.at(dir.rva, 40) else { return };
    let functions = u32le(&table, 20).unwrap_or(0) as usize;
    if functions == 0 || functions > MAX_EXPORTS {
        return;
    }
    let live = u32le(&table, 28).and_then(|rva| img.at(rva, functions * 4)).map_or(functions, |slots| slots.as_chunks::<4>().0.iter().filter(|s| s.iter().any(|&b| b != 0)).count());
    if live == 0 {
        return;
    }
    let name = u32le(&table, 12).and_then(|rva| img.cstr(rva, NAME_BYTES)).unwrap_or_else(|| "?".to_owned());
    found.text(Section::Exports, name, live.to_string());
}
