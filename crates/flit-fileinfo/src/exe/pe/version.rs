use super::{u16le, u32le, utf16};
use crate::{Field, Found, Section};

const MAX_CHILDREN: usize = 256;

struct Node<'a> {
    key: String,
    value: &'a [u8],
    rest: &'a [u8],
    children: (usize, usize),
}

fn align(at: usize) -> usize {
    at.saturating_add(3) & !3
}

fn node(buf: &[u8], start: usize, limit: usize) -> Option<(Node<'_>, usize)> {
    let length = usize::from(u16le(buf, start)?);
    let value_len = usize::from(u16le(buf, start + 2)?);
    let text = u16le(buf, start + 4)? == 1;
    if length < 6 {
        return None;
    }
    let end = start.checked_add(length)?.min(limit).min(buf.len());
    let mut at = start + 6;
    let mut units = Vec::new();
    loop {
        let unit = u16le(buf, at).filter(|_| at + 2 <= end)?;
        at += 2;
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    let key = String::from_utf16_lossy(&units);
    let value_at = align(at).min(end);
    let value_end = value_at.saturating_add(if text { value_len * 2 } else { value_len }).min(end);
    let value = buf.get(value_at..value_end)?;
    let rest = buf.get(value_at..end)?;
    Some((Node { key, value, rest, children: (align(value_end).min(end), end) }, end))
}

fn children(buf: &[u8], (mut at, end): (usize, usize)) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    while at + 6 <= end && out.len() < MAX_CHILDREN {
        let Some((child, child_end)) = node(buf, at, end) else { break };
        out.push(child);
        let next = align(child_end);
        if next <= at {
            break;
        }
        at = next;
    }
    out
}

pub(super) fn read(buf: &[u8], found: &mut Found) {
    let Some((root, _)) = node(buf, 0, buf.len()) else { return };
    if !root.key.eq_ignore_ascii_case("VS_VERSION_INFO") {
        return;
    }
    let fixed = (u32le(root.value, 0) == Some(0xfeef_04bd)).then(|| (pair(root.value, 8), pair(root.value, 16)));
    let mut tables: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut translations: Vec<String> = Vec::new();
    for child in children(buf, root.children) {
        if child.key.eq_ignore_ascii_case("StringFileInfo") {
            for table in children(buf, child.children) {
                let strings = children(buf, table.children).into_iter().map(|s| (s.key, utf16(s.rest).trim().to_owned())).collect();
                tables.push((table.key.to_ascii_lowercase(), strings));
            }
        } else if child.key.eq_ignore_ascii_case("VarFileInfo") {
            for var in children(buf, child.children) {
                if var.key.eq_ignore_ascii_case("Translation") {
                    translations.extend(var.value.as_chunks::<4>().0.iter().filter_map(|c| Some(format!("{:04x}{:04x}", u16le(c, 0)?, u16le(c, 2)?))));
                }
            }
        }
    }
    let chosen = translations.iter().find_map(|t| tables.iter().find(|(key, _)| key == t)).or_else(|| tables.first());
    let get = |name: &str| chosen.and_then(|(_, strings)| strings.iter().find(|(k, v)| k.eq_ignore_ascii_case(name) && !v.is_empty()).map(|(_, v)| v.clone()));
    let fixed_text = |v: Option<(u32, u32)>| v.filter(|&(ms, ls)| ms != 0 || ls != 0).map(|(ms, ls)| format!("{}.{}.{}.{}", ms >> 16, ms & 0xffff, ls >> 16, ls & 0xffff));
    let rows = [
        (Field::FileDescription, get("FileDescription")),
        (Field::Product, get("ProductName")),
        (Field::Company, get("CompanyName")),
        (Field::FileVersion, get("FileVersion").or_else(|| fixed_text(fixed.and_then(|f| f.0)))),
        (Field::ProductVersion, get("ProductVersion").or_else(|| fixed_text(fixed.and_then(|f| f.1)))),
        (Field::Copyright, get("LegalCopyright")),
        (Field::Trademarks, get("LegalTrademarks")),
        (Field::OriginalName, get("OriginalFilename")),
        (Field::InternalName, get("InternalName")),
        (Field::Comments, get("Comments")),
    ];
    for (field, value) in rows {
        if let Some(value) = value {
            found.field(Section::Program, field, value);
        }
    }
}

fn pair(value: &[u8], at: usize) -> Option<(u32, u32)> {
    Some((u32le(value, at)?, u32le(value, at + 4)?))
}
