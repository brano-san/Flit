use super::palm::{date, le16, le32};
use super::zipped::strip_markup;
use crate::picture::MAX_PIXELS;
use crate::{picture, read_at, Cover, Field, Found, Section, MAX_ENTRY_BYTES, MAX_TEXT_BYTES};
use flate2::read::ZlibDecoder;
use flit_core::ui::Bitmap;
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAGIC: &[u8] = b"L\0R\0F\0\0\0";
const HEADER_LEN: usize = 0x58;
const INFO_AT: u64 = 0x54;
const THUMBNAIL_VERSION: u16 = 800;
const MAX_XML_EVENTS: usize = 100_000;
const MAX_XML_DEPTH: usize = 16;

pub(super) fn read(file: &mut File, _path: &Path) -> Option<Found> {
    let len = file.metadata().ok()?.len();
    let head = read_at(file, 0, HEADER_LEN)?;
    if !head.starts_with(MAGIC) {
        return None;
    }
    let version = le16(&head, 8)?;
    let info_size = usize::from(le16(&head, 0x4C)?);
    let mut found = Found::default();
    let mut info_end = None;
    if info_size > 4 && INFO_AT + info_size as u64 <= len {
        if let Some(raw) = read_at(file, INFO_AT, info_size) {
            info_end = Some(INFO_AT + info_size as u64);
            if let Some(text) = inflate(&raw).as_deref().and_then(decode_text) {
                info(&text, &mut found);
            }
        }
    }
    found.field(Section::Book, Field::Format, "Sony BBeB (LRF)");
    if version >= THUMBNAIL_VERSION {
        let size = u64::from(le32(&head, 0x50)?);
        if let Some(at) = info_end.filter(|&at| size > 0 && size <= MAX_ENTRY_BYTES && at + size <= len) {
            found.cover = read_at(file, at, usize::try_from(size).ok()?).and_then(thumbnail);
        }
    }
    Some(found)
}

fn inflate(raw: &[u8]) -> Option<Vec<u8>> {
    let expected = usize::try_from(le32(raw, 0)?).ok()?;
    if expected == 0 || expected > MAX_TEXT_BYTES {
        return None;
    }
    let mut out = Vec::new();
    ZlibDecoder::new(raw.get(4..)?).take(expected as u64).read_to_end(&mut out).ok()?;
    (!out.is_empty()).then_some(out)
}

fn decode_text(bytes: &[u8]) -> Option<String> {
    let utf16 = |big: bool, body: &[u8]| {
        let units = body.as_chunks::<2>().0.iter().map(|p| if big { u16::from_be_bytes([p[0], p[1]]) } else { u16::from_le_bytes([p[0], p[1]]) });
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect::<String>()
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => Some(utf16(false, rest)),
        [0xFE, 0xFF, rest @ ..] => Some(utf16(true, rest)),
        [b'<', 0, ..] => Some(utf16(false, bytes)),
        [0, b'<', ..] => Some(utf16(true, bytes)),
        [0xEF, 0xBB, 0xBF, rest @ ..] => std::str::from_utf8(rest).ok().map(str::to_string),
        _ => std::str::from_utf8(bytes).ok().map(str::to_string),
    }
}

fn with_reading(text: &str, reading: &str) -> String {
    let (text, reading) = (text.trim(), reading.trim());
    if reading.is_empty() || reading == text {
        text.to_string()
    } else {
        format!("{text} ({reading})")
    }
}

fn info(xml: &str, found: &mut Found) {
    let mut reader = Reader::from_str(xml);
    let mut stack: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut reading = String::new();
    let mut authors = Vec::new();
    let mut genres = Vec::new();
    for _ in 0..MAX_XML_EVENTS {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return;
                }
                stack.push(String::from_utf8_lossy(e.local_name().as_ref()).into_owned());
                text.clear();
                reading = e.try_get_attribute("reading").ok().flatten().and_then(|a| a.normalized_value(XmlVersion::Implicit1_0).ok()).map(|v| v.into_owned()).unwrap_or_default();
            }
            Ok(Event::Text(t)) => {
                if let Ok(t) = t.xml10_content() {
                    text.push_str(&t);
                }
            }
            Ok(Event::CData(t)) => {
                if let Ok(t) = t.decode() {
                    text.push_str(&t);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    text.push(c);
                } else if let Ok(name) = r.decode() {
                    text.push_str(match name.as_ref() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    });
                }
            }
            Ok(Event::End(_)) => {
                let Some(name) = stack.pop() else { return };
                let parent = stack.last().map(String::as_str).unwrap_or_default();
                let value = text.trim();
                match (parent, name.as_str()) {
                    ("BookInfo", "Title") => found.field(Section::Book, Field::Title, with_reading(value, &reading)),
                    ("BookInfo", "Author") => authors.push(with_reading(value, &reading)),
                    ("BookInfo", "BookID") => found.field(Section::Book, Field::Identifier, value),
                    ("BookInfo", "Publisher") => found.field(Section::Book, Field::Publisher, value),
                    ("BookInfo", "Category" | "Classification") => genres.push(value.to_string()),
                    ("BookInfo", "FreeText") => found.field(Section::Book, Field::Description, strip_markup(value)),
                    ("DocInfo", "Language") => found.field(Section::Book, Field::Language, value),
                    ("DocInfo", "Creator" | "Producer") => found.field(Section::Book, Field::Producer, value),
                    ("DocInfo", "CreationDate") => found.field(Section::Book, Field::Published, date(value)),
                    ("DocInfo", "Page") if value.parse::<u32>().is_ok_and(|p| p > 0) => found.field(Section::Book, Field::Pages, value),
                    _ => {}
                }
                text.clear();
                reading.clear();
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    authors.retain(|a| !a.is_empty());
    found.field(Section::Book, Field::Authors, authors.join(", "));
    genres.retain(|g| !g.is_empty());
    genres.dedup();
    found.field(Section::Book, Field::Genre, genres.join(", "));
}

fn thumbnail(bytes: Vec<u8>) -> Option<Cover> {
    if matches!(picture::sniff(&bytes), Some("jpeg" | "png" | "gif")) {
        return Some(Cover::Encoded(bytes));
    }
    bmp(&bytes).map(Cover::Decoded)
}

pub(super) fn bmp(bytes: &[u8]) -> Option<Bitmap> {
    if bytes.get(..2) != Some(b"BM".as_slice()) {
        return None;
    }
    let data_at = usize::try_from(le32(bytes, 10)?).ok()?;
    let info_len = le32(bytes, 14)?;
    if info_len < 40 {
        return None;
    }
    let width = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
    let height = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
    let bits = le16(bytes, 28)?;
    let compression = le32(bytes, 30)?;
    if width <= 0 || height == 0 || !(compression == 0 || (compression == 3 && bits == 32)) {
        return None;
    }
    let w = width.unsigned_abs();
    let h = height.unsigned_abs();
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let palette: Vec<[u8; 3]> = if bits <= 8 {
        let start = 14usize.checked_add(usize::try_from(info_len).ok()?)?;
        let colours = match le32(bytes, 46)? {
            0 => 1usize << bits,
            n => usize::try_from(n).ok()?.min(256),
        };
        (0..colours).map(|i| bytes.get(start + i * 4..start + i * 4 + 3).map_or([0; 3], |c| [c[2], c[1], c[0]])).collect()
    } else {
        Vec::new()
    };
    if !matches!(bits, 1 | 4 | 8 | 24 | 32) {
        return None;
    }
    let (wu, hu) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    let stride = (wu.checked_mul(usize::from(bits))?.checked_add(31)? / 32).checked_mul(4)?;
    let needed = data_at.checked_add(stride.checked_mul(hu)?)?;
    if needed > bytes.len() {
        return None;
    }
    let mut rgba = Vec::with_capacity(wu * hu * 4);
    for y in 0..hu {
        let row_index = if height > 0 { hu - 1 - y } else { y };
        let row = bytes.get(data_at + row_index * stride..data_at + (row_index + 1) * stride)?;
        for x in 0..wu {
            let rgb = match bits {
                24 => {
                    let p = row.get(x * 3..x * 3 + 3)?;
                    [p[2], p[1], p[0]]
                }
                32 => {
                    let p = row.get(x * 4..x * 4 + 4)?;
                    [p[2], p[1], p[0]]
                }
                _ => {
                    let per_byte = 8 / usize::from(bits);
                    let byte = *row.get(x / per_byte)?;
                    let shift = 8 - usize::from(bits) * (x % per_byte + 1);
                    let index = usize::from((byte >> shift) & ((1u16 << bits) - 1) as u8);
                    *palette.get(index)?
                }
            };
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    Some(Bitmap { width: w, height: h, rgba })
}

#[cfg(test)]
#[path = "../../test/lrf.rs"]
mod tests;
