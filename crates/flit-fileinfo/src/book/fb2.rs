use super::zipped::{self, date, encoding_of, picture_of, series, Builder, Element, Zipped};
use crate::{Field, Found, Section, MAX_ENTRY_BYTES, MAX_TEXT_BYTES};
use encoding_rs::{Encoding, UTF_8};
use quick_xml::events::Event;
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
use std::path::Path;

const MAX_ZIPPED_FB2: u64 = 1 << 30;
const MAX_TAG: usize = 4096;
const MAX_PEOPLE: usize = 64;

pub(super) fn read(file: &mut File, _path: &Path, _ext: &str) -> Option<Found> {
    let mut src = BufReader::new(file);
    if src.fill_buf().ok()?.starts_with(b"PK") {
        let mut zip = Zipped::open(src)?;
        return read_zipped(&mut zip);
    }
    let mut found = read_buffered(src)?;
    found.field(Section::Book, Field::Format, "FB2");
    Some(found)
}

pub(super) fn read_zipped<R: Read + Seek>(zip: &mut Zipped<R>) -> Option<Found> {
    let index = zip.names().iter().position(|n| n.to_ascii_lowercase().ends_with(".fb2"))?;
    let entry = zip.stream(index)?;
    let mut found = read_stream(entry.take(MAX_ZIPPED_FB2))?;
    found.field(Section::Book, Field::Format, "FBZ");
    Some(found)
}

pub(super) fn read_stream(source: impl Read) -> Option<Found> {
    read_buffered(BufReader::new(source))
}

fn read_buffered(mut src: impl BufRead) -> Option<Found> {
    let encoding = encoding_of(src.fill_buf().ok()?);
    if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE {
        let mut raw = Vec::new();
        src.take(MAX_ENTRY_BYTES).read_to_end(&mut raw).ok()?;
        let (text, _, _) = encoding.decode(&raw);
        return scan(&mut Cursor::new(text.as_bytes()), UTF_8);
    }
    scan(&mut src, encoding)
}

fn scan(src: &mut impl BufRead, encoding: &'static Encoding) -> Option<Found> {
    let description = description(src, encoding)?;
    let mut found = Found::default();
    let cover_id = fill(&description, &mut found);
    if let Some(id) = cover_id {
        found.cover = find_binary(&mut BufReader::with_capacity(1 << 16, src), &id, encoding).and_then(picture_of);
    }
    Some(found)
}

fn description(src: &mut impl BufRead, encoding: &'static Encoding) -> Option<Element> {
    let mut reader = zipped::reader(src.take(MAX_TEXT_BYTES as u64));
    let mut buf = Vec::new();
    let mut builder: Option<Builder> = None;
    let mut root_seen = false;
    loop {
        buf.clear();
        let event = match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(event) => event,
        };
        if let Some(b) = builder.as_mut() {
            b.feed(&event);
            if b.done() {
                break;
            }
            continue;
        }
        if let Event::Start(e) = &event {
            let name = e.local_name();
            let name = name.as_ref();
            if !root_seen {
                if !name.eq_ignore_ascii_case(b"FictionBook") {
                    return None;
                }
                root_seen = true;
            } else if name.eq_ignore_ascii_case(b"description") {
                let mut b = Builder::new(encoding);
                b.feed(&event);
                builder = Some(b);
            } else if name.eq_ignore_ascii_case(b"body") || name.eq_ignore_ascii_case(b"binary") {
                break;
            }
        } else if let Event::Empty(_) = &event {
            if !root_seen {
                return None;
            }
        }
    }
    builder?.finish()
}

fn person(e: &Element) -> String {
    let parts: Vec<String> = ["first-name", "middle-name", "last-name"].iter().filter_map(|n| e.child(n)).map(|c| c.text().trim().to_owned()).filter(|t| !t.is_empty()).collect();
    if parts.is_empty() {
        e.child("nickname").map(|n| n.text().trim().to_owned()).unwrap_or_default()
    } else {
        parts.join(" ")
    }
}

fn people(info: &Element, name: &str) -> String {
    let mut list: Vec<String> = Vec::new();
    for p in info.elements().filter(|e| e.is(name)).take(MAX_PEOPLE).map(person) {
        if !p.is_empty() && !list.contains(&p) {
            list.push(p);
        }
    }
    list.join(", ")
}

fn texts(info: &Element, name: &str) -> String {
    let mut list: Vec<String> = Vec::new();
    for t in info.elements().filter(|e| e.is(name)).take(MAX_PEOPLE).map(|e| e.text().trim().to_owned()) {
        if !t.is_empty() && !list.contains(&t) {
            list.push(t);
        }
    }
    list.join(", ")
}

fn sequence(info: &Element) -> Option<String> {
    let s = info.elements().find(|e| e.is("sequence") && e.attr("name").is_some_and(|n| !n.trim().is_empty()))?;
    Some(series(s.attr("name")?, s.attr("number")))
}

fn text_of(e: Option<&Element>) -> Option<String> {
    e.map(|e| e.text().trim().to_owned()).filter(|t| !t.is_empty())
}

fn fill(description: &Element, found: &mut Found) -> Option<String> {
    let title = description.child("title-info");
    let publish = description.child("publish-info");
    let document = description.child("document-info");
    let put = |found: &mut Found, field: Field, value: &str| found.field(Section::Book, field, value);
    if let Some(t) = title {
        if let Some(v) = text_of(t.child("book-title")) {
            put(found, Field::Title, &v);
        }
        put(found, Field::Authors, &people(t, "author"));
        put(found, Field::Translators, &people(t, "translator"));
    }
    if let Some(s) = title.and_then(sequence).or_else(|| publish.and_then(sequence)) {
        put(found, Field::Series, &s);
    }
    if let Some(v) = text_of(publish.and_then(|p| p.child("publisher"))) {
        put(found, Field::Publisher, &v);
    }
    let written = title.and_then(|t| t.child("date")).and_then(|d| d.attr("value").map(str::to_owned).filter(|v| !v.trim().is_empty()).or_else(|| text_of(Some(d))));
    if let Some(v) = text_of(publish.and_then(|p| p.child("year"))).or(written) {
        put(found, Field::Published, &date(&v));
    }
    if let Some(t) = title {
        put(found, Field::Language, &texts(t, "lang"));
        put(found, Field::Genre, &texts(t, "genre"));
        if let Some(v) = text_of(t.child("keywords")) {
            put(found, Field::Keywords, &v);
        }
    }
    if let Some(v) = text_of(publish.and_then(|p| p.child("isbn"))) {
        put(found, Field::Isbn, &v);
    }
    if let Some(v) = text_of(title.and_then(|t| t.child("annotation"))) {
        put(found, Field::Description, &v);
    }
    if let Some(v) = text_of(document.and_then(|d| d.child("program-used"))) {
        put(found, Field::Producer, &v);
    }
    let image = title.and_then(|t| t.path(&["coverpage", "image"]))?;
    let href = image.attr("href")?.trim();
    let id = href.strip_prefix('#').unwrap_or(href);
    (!id.is_empty()).then(|| id.to_owned())
}

fn skip_to(src: &mut impl BufRead, byte: u8) -> Option<()> {
    loop {
        let buf = src.fill_buf().ok()?;
        if buf.is_empty() {
            return None;
        }
        match buf.iter().position(|&b| b == byte) {
            Some(at) => {
                src.consume(at + 1);
                return Some(());
            }
            None => {
                let n = buf.len();
                src.consume(n);
            }
        }
    }
}

fn skip_comment(src: &mut impl BufRead) -> Option<()> {
    let mut previous = [0; 2];
    loop {
        let buf = src.fill_buf().ok()?;
        if buf.is_empty() {
            return None;
        }
        for (i, &b) in buf.iter().enumerate() {
            if b == b'>' && previous == *b"--" {
                src.consume(i + 1);
                return Some(());
            }
            previous = [previous[1], b];
        }
        let n = buf.len();
        src.consume(n);
    }
}

enum ReadEnd {
    Delimiter,
    Limit,
    Eof,
}

fn read_until(src: &mut impl BufRead, byte: u8, cap: usize, out: &mut Vec<u8>) -> Option<ReadEnd> {
    loop {
        let buf = src.fill_buf().ok()?;
        if buf.is_empty() {
            return Some(ReadEnd::Eof);
        }
        let (take, found) = match buf.iter().position(|&b| b == byte) {
            Some(at) => (at, true),
            None => (buf.len(), false),
        };
        if out.len().saturating_add(take) > cap {
            return Some(ReadEnd::Limit);
        }
        out.extend_from_slice(buf.get(..take).unwrap_or(&[]));
        src.consume(if found { take + 1 } else { take });
        if found {
            return Some(ReadEnd::Delimiter);
        }
    }
}

fn binary_id(tag: &[u8], encoding: &'static Encoding) -> Option<String> {
    let name_end = tag.iter().position(|b| b.is_ascii_whitespace() || *b == b'/').unwrap_or(tag.len());
    let name = tag.get(..name_end)?;
    let local = name.rsplit(|&b| b == b':').next()?;
    if !local.eq_ignore_ascii_case(b"binary") {
        return None;
    }
    let mut wrapped = Vec::with_capacity(tag.len() + 2);
    wrapped.push(b'<');
    wrapped.extend_from_slice(tag);
    wrapped.push(b'>');
    let mut reader = zipped::reader(wrapped.as_slice());
    let mut buf = Vec::new();
    let Ok(Event::Start(e) | Event::Empty(e)) = reader.read_event_into(&mut buf) else { return None };
    let mut b = Builder::new(encoding);
    b.open(&e, true);
    let element = b.finish()?;
    element.attr("id").map(|v| v.trim().to_owned())
}

fn find_binary(src: &mut impl BufRead, id: &str, encoding: &'static Encoding) -> Option<Vec<u8>> {
    let cap = (MAX_ENTRY_BYTES as usize / 3).saturating_mul(4).saturating_add(1 << 16);
    let mut tag = Vec::new();
    loop {
        skip_to(src, b'<')?;
        let ahead = src.fill_buf().ok()?;
        if ahead.first() == Some(&b'!') {
            let mut prefix = [0; 3];
            src.read_exact(&mut prefix).ok()?;
            if prefix == *b"!--" {
                skip_comment(src)?;
            }
            continue;
        }
        let probe = ahead.get(..ahead.len().min(24)).unwrap_or(&[]);
        if probe.len() >= 24 && !probe.windows(6).any(|w| w.eq_ignore_ascii_case(b"binary")) {
            continue;
        }
        tag.clear();
        match read_until(src, b'>', MAX_TAG, &mut tag)? {
            ReadEnd::Eof => return None,
            ReadEnd::Limit => {
                skip_to(src, b'>')?;
                continue;
            }
            ReadEnd::Delimiter => {}
        }
        if tag.last() == Some(&b'/') || binary_id(&tag, encoding).as_deref() != Some(id) {
            continue;
        }
        let mut data = Vec::new();
        if matches!(read_until(src, b'<', cap, &mut data)?, ReadEnd::Limit) {
            return None;
        }
        return base64(&data);
    }
}

fn base64(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in data {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
#[path = "../../test/fb2.rs"]
mod tests;
