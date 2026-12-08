use super::palm::{le16, le32, le64, strip_markup};
use crate::{picture, read_at, read_head, Cover, Field, Found, Section, MAX_ENTRY_BYTES};
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

const CONT: &[u8] = b"CONT";
const ENTY: &[u8] = b"ENTY";
const DRMION: &[u8] = b"\xEADRMION\xEE";
const ZIP: &[u8] = b"PK\x03\x04";
const BVM: &[u8] = b"\xE0\x01\x00\xEA";
const INDEX_ENTRY_LEN: usize = 24;
const MAX_INDEX_ENTRIES: usize = 200_000;
const MAX_HEADER_BYTES: usize = 1 << 20;
const MAX_FRAGMENT_BYTES: usize = 4 << 20;
const MAX_SYMBOLS_BYTES: usize = 8 << 20;
const MAX_MEDIA_SCAN: usize = 256;
const MAX_RESOURCE_SCAN: usize = 512;
const MAX_ZIP_ENTRIES: usize = 1024;
const MAX_ZIP_CONTAINERS: usize = 4;
const MAX_RESOURCE_FRAGMENT_BYTES: usize = 64 << 10;
const MAX_ION_VALUES: usize = 1 << 20;
const MAX_ION_DEPTH: u8 = 32;
const SYSTEM_SYMBOLS: u32 = 9;

const SYM_ANNOTATED_TABLE: u32 = 3;
const SYM_IMPORTS: u32 = 6;
const SYM_SYMBOLS: u32 = 7;
const SYM_MAX_ID: u32 = 8;
const SYM_INDEX_OFFSET: u32 = 413;
const SYM_INDEX_LENGTH: u32 = 414;
const SYM_DOC_SYMBOLS_OFFSET: u32 = 415;
const SYM_DOC_SYMBOLS_LENGTH: u32 = 416;
const SYM_RAW_MEDIA: u32 = 417;
const SYM_BOOK_METADATA: u32 = 490;
const SYM_CATEGORISED: u32 = 491;
const SYM_KEY: u32 = 492;
const SYM_CATEGORY: u32 = 495;
const SYM_METADATA: u32 = 258;
const SYM_VALUE: u32 = 307;
const SYM_EXTERNAL_RESOURCE: u32 = 164;
const SYM_LOCATION: u32 = 165;
const SYM_RESOURCE_NAME: u32 = 175;

pub(super) fn sniff(head: &[u8]) -> bool {
    head.starts_with(CONT) || head.starts_with(DRMION) || head.starts_with(ZIP)
}

pub(super) fn read(file: &mut File, path: &Path) -> Option<Found> {
    let head = read_head(file, 16)?;
    let mut found = Found::default();
    if head.starts_with(DRMION) {
        found.field(Section::Book, Field::Format, "KFX (DRM)");
        found.field(Section::Book, Field::Drm, "Amazon KFX");
        return Some(found);
    }
    if head.starts_with(CONT) {
        let len = file.metadata().ok()?.len();
        let book = Book::read(file, len)?;
        book.fill(&mut found);
        return Some(found);
    }
    if head.starts_with(ZIP) {
        return zipped(path);
    }
    None
}

fn zipped(path: &Path) -> Option<Found> {
    let mut archive = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let mut merged: Option<Book> = None;
    let mut drm = false;
    let mut containers = 0;
    for index in 0..archive.len().min(MAX_ZIP_ENTRIES) {
        let Ok(mut entry) = archive.by_index(index) else { continue };
        if entry.is_dir() || entry.size() > MAX_ENTRY_BYTES {
            continue;
        }
        let mut bytes = Vec::new();
        if entry.by_ref().take(DRMION.len() as u64).read_to_end(&mut bytes).is_err() {
            continue;
        }
        if bytes.starts_with(DRMION) {
            drm = true;
            continue;
        }
        if !bytes.starts_with(CONT) || containers >= MAX_ZIP_CONTAINERS {
            continue;
        }
        containers += 1;
        if entry.by_ref().take(MAX_ENTRY_BYTES).read_to_end(&mut bytes).is_err() {
            continue;
        }
        let len = bytes.len() as u64;
        let Some(book) = Book::read(&mut Cursor::new(bytes), len) else { continue };
        merged = Some(match merged {
            None => book,
            Some(mut have) => {
                have.merge(book);
                have
            }
        });
    }
    let mut found = Found::default();
    match merged {
        Some(book) => book.fill(&mut found),
        None if drm => {
            found.field(Section::Book, Field::Format, "KFX (DRM)");
            found.field(Section::Book, Field::Drm, "Amazon KFX");
        }
        None => return None,
    }
    if drm {
        found.field(Section::Book, Field::Drm, "Amazon KFX");
    }
    Some(found)
}

#[derive(Default)]
struct Book {
    pairs: Vec<(String, String)>,
    cover: Option<Vec<u8>>,
    drm: bool,
}

impl Book {
    fn read(src: &mut (impl Read + Seek), len: u64) -> Option<Book> {
        let container = Container::open(src, len)?;
        let mut book = Book::default();
        let symbols = container.symbols(src).unwrap_or_default();
        let mut cover_name = None;
        if let Some(entry) = container.entries.iter().find(|e| e.kind == SYM_BOOK_METADATA) {
            if let Some(value) = container.fragment(src, entry, MAX_FRAGMENT_BYTES) {
                for (key, value) in metadata_pairs(&value) {
                    match value {
                        Ion::String(text) => book.pairs.push((key, text)),
                        Ion::Symbol(id) if key == "cover_image" => cover_name = Some(id),
                        _ => {}
                    }
                }
            }
        }
        if let Some(name) = book.pairs.iter().find(|(k, _)| k == "cover_image").map(|(_, v)| v.clone()) {
            cover_name = symbols.id(&name);
        }
        book.pairs.retain(|(k, _)| k != "cover_image");
        book.cover = cover_name.and_then(|name| container.named_cover(src, &symbols, name)).or_else(|| container.largest_image(src));
        Some(book)
    }

    fn merge(&mut self, other: Book) {
        if self.pairs.is_empty() {
            self.pairs = other.pairs;
        }
        if self.cover.is_none() {
            self.cover = other.cover;
        }
        self.drm |= other.drm;
    }

    fn values(&self, key: &str) -> Vec<&str> {
        self.pairs.iter().filter(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.trim()).filter(|v| !v.is_empty()).collect()
    }

    fn fill(self, found: &mut Found) {
        let first = |key: &str| self.values(key).into_iter().next();
        if let Some(v) = first("title") {
            found.field(Section::Book, Field::Title, v);
        }
        found.field(Section::Book, Field::Authors, self.values("author").join(", "));
        if let Some(v) = first("publisher") {
            found.field(Section::Book, Field::Publisher, v);
        }
        if let Some(v) = first("issue_date") {
            found.field(Section::Book, Field::Published, super::palm::date(v));
        }
        if let Some(v) = first("language") {
            found.field(Section::Book, Field::Language, v);
        }
        if let Some(v) = first("ASIN") {
            found.field(Section::Book, Field::Identifier, v);
        }
        if let Some(v) = first("description") {
            found.field(Section::Book, Field::Description, strip_markup(v));
        }
        found.field(Section::Book, Field::Format, if self.drm { "KFX (DRM)" } else { "KFX" });
        if self.drm {
            found.field(Section::Book, Field::Drm, "Amazon KFX");
        }
        found.cover = self.cover.map(Cover::Encoded);
    }
}

fn metadata_pairs(value: &Ion) -> Vec<(String, Ion)> {
    let mut out = Vec::new();
    let Some(Ion::List(groups)) = value.get(SYM_CATEGORISED) else { return out };
    for group in groups {
        let category = match group.get(SYM_CATEGORY) {
            Some(Ion::String(s)) => s.as_str(),
            _ => "",
        };
        if !category.is_empty() && category != "kindle_title_metadata" {
            continue;
        }
        let Some(Ion::List(items)) = group.get(SYM_METADATA) else { continue };
        for item in items {
            let (Some(Ion::String(key)), Some(value)) = (item.get(SYM_KEY), item.get(SYM_VALUE)) else { continue };
            out.push((key.clone(), value.clone()));
        }
    }
    out
}

struct IndexEntry {
    id: u32,
    kind: u32,
    offset: u64,
    length: u64,
}

struct Container {
    header_len: u64,
    len: u64,
    entries: Vec<IndexEntry>,
    doc_symbols: Option<(u64, u64)>,
}

impl Container {
    fn open(src: &mut (impl Read + Seek), len: u64) -> Option<Container> {
        let head = read_at(src, 0, 18)?;
        if !head.starts_with(CONT) {
            return None;
        }
        let version = le16(&head, 4)?;
        if !(1..=2).contains(&version) {
            return None;
        }
        let header_len = u64::from(le32(&head, 6)?);
        let info_offset = u64::from(le32(&head, 10)?);
        let info_len = usize::try_from(le32(&head, 14)?).ok()?;
        if header_len > len || info_len > MAX_HEADER_BYTES || info_offset.checked_add(info_len as u64)? > len {
            return None;
        }
        let info_bytes = read_at(src, info_offset, info_len)?;
        let info = Ion::document(&info_bytes)?;
        let number = |sym: u32| match info.get(sym) {
            Some(Ion::Int(v)) => u64::try_from(*v).ok(),
            _ => None,
        };
        let index_offset = number(SYM_INDEX_OFFSET)?;
        let index_len = usize::try_from(number(SYM_INDEX_LENGTH)?).ok()?;
        if index_len % INDEX_ENTRY_LEN != 0 || index_len / INDEX_ENTRY_LEN > MAX_INDEX_ENTRIES || index_offset.checked_add(index_len as u64)? > len {
            return None;
        }
        let table = read_at(src, index_offset, index_len)?;
        let mut entries = Vec::with_capacity(index_len / INDEX_ENTRY_LEN);
        for row in table.chunks_exact(INDEX_ENTRY_LEN) {
            entries.push(IndexEntry { id: le32(row, 0)?, kind: le32(row, 4)?, offset: le64(row, 8)?, length: le64(row, 16)? });
        }
        let doc_symbols = number(SYM_DOC_SYMBOLS_OFFSET).zip(number(SYM_DOC_SYMBOLS_LENGTH)).filter(|(o, l)| o.checked_add(*l).is_some_and(|e| e <= len));
        Some(Container { header_len, len, entries, doc_symbols })
    }

    fn payload(&self, src: &mut (impl Read + Seek), entry: &IndexEntry, max: usize) -> Option<Vec<u8>> {
        let start = self.header_len.checked_add(entry.offset)?;
        if start.checked_add(entry.length)? > self.len || entry.length < 10 {
            return None;
        }
        let head = read_at(src, start, 10)?;
        if !head.starts_with(ENTY) {
            return None;
        }
        let skip = u64::from(le32(&head, 6)?);
        let size = entry.length.checked_sub(skip)?;
        if size > max as u64 {
            return None;
        }
        read_at(src, start + skip, usize::try_from(size).ok()?)
    }

    fn fragment(&self, src: &mut (impl Read + Seek), entry: &IndexEntry, max: usize) -> Option<Ion> {
        Ion::document(&self.payload(src, entry, max)?)
    }

    fn symbols(&self, src: &mut (impl Read + Seek)) -> Option<Symbols> {
        let (offset, len) = self.doc_symbols?;
        let len = usize::try_from(len).ok()?;
        if len > MAX_SYMBOLS_BYTES {
            return None;
        }
        Symbols::parse(&read_at(src, offset, len)?)
    }

    fn named_cover(&self, src: &mut (impl Read + Seek), symbols: &Symbols, name: u32) -> Option<Vec<u8>> {
        for entry in self.entries.iter().filter(|e| e.kind == SYM_EXTERNAL_RESOURCE).take(MAX_RESOURCE_SCAN) {
            let Some(value) = self.fragment(src, entry, MAX_RESOURCE_FRAGMENT_BYTES) else { continue };
            let named = matches!(value.get(SYM_RESOURCE_NAME), Some(Ion::Symbol(id)) if *id == name) || (entry.id == name && value.get(SYM_RESOURCE_NAME).is_none());
            if !named {
                continue;
            }
            let location = match value.get(SYM_LOCATION) {
                Some(Ion::String(s)) => symbols.id(s),
                Some(Ion::Symbol(id)) => Some(*id),
                _ => None,
            }?;
            let media = self.entries.iter().find(|e| e.kind == SYM_RAW_MEDIA && e.id == location)?;
            return self.payload(src, media, MAX_ENTRY_BYTES as usize).filter(|b| is_image(b));
        }
        None
    }

    fn largest_image(&self, src: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
        let media = self.entries.iter().filter(|e| e.kind == SYM_RAW_MEDIA).take(MAX_MEDIA_SCAN);
        let mut best: Option<&IndexEntry> = None;
        for entry in media {
            if entry.length > MAX_ENTRY_BYTES || best.is_some_and(|b| b.length >= entry.length) {
                continue;
            }
            if self.sniff_head(src, entry).is_some_and(|b| is_image(&b)) {
                best = Some(entry);
            }
        }
        self.payload(src, best?, MAX_ENTRY_BYTES as usize)
    }

    fn sniff_head(&self, src: &mut (impl Read + Seek), entry: &IndexEntry) -> Option<Vec<u8>> {
        let start = self.header_len.checked_add(entry.offset)?;
        let head = read_at(src, start, 10)?;
        if !head.starts_with(ENTY) {
            return None;
        }
        read_at(src, start.checked_add(u64::from(le32(&head, 6)?))?, 8)
    }
}

fn is_image(bytes: &[u8]) -> bool {
    matches!(picture::sniff(bytes), Some("jpeg" | "png" | "gif"))
}

#[derive(Default)]
struct Symbols {
    first_local: u32,
    names: Vec<String>,
}

impl Symbols {
    fn parse(bytes: &[u8]) -> Option<Symbols> {
        let mut reader = IonReader { bytes, pos: 0, budget: MAX_ION_VALUES };
        let table = loop {
            let (annotations, value) = reader.top()?;
            if annotations.first() == Some(&SYM_ANNOTATED_TABLE) {
                break value;
            }
        };
        let mut first_local = SYSTEM_SYMBOLS + 1;
        if let Some(Ion::List(imports)) = table.get(SYM_IMPORTS) {
            for import in imports {
                if let Some(Ion::Int(max)) = import.get(SYM_MAX_ID) {
                    first_local = first_local.checked_add(u32::try_from(*max).ok()?)?;
                }
            }
        }
        let names = match table.get(SYM_SYMBOLS) {
            Some(Ion::List(list)) => list.iter().map(|s| if let Ion::String(s) = s { s.clone() } else { String::new() }).collect(),
            _ => Vec::new(),
        };
        Some(Symbols { first_local, names })
    }

    fn id(&self, name: &str) -> Option<u32> {
        let at = self.names.iter().position(|n| n == name)?;
        self.first_local.checked_add(u32::try_from(at).ok()?)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Ion {
    Null,
    Bool(bool),
    Int(i64),
    Symbol(u32),
    String(String),
    List(Vec<Ion>),
    Struct(Vec<(u32, Ion)>),
    Other,
}

impl Ion {
    fn document(bytes: &[u8]) -> Option<Ion> {
        let mut reader = IonReader { bytes, pos: 0, budget: MAX_ION_VALUES };
        loop {
            let (annotations, value) = reader.top()?;
            if annotations.first() != Some(&SYM_ANNOTATED_TABLE) {
                return Some(value);
            }
        }
    }

    fn get(&self, field: u32) -> Option<&Ion> {
        match self {
            Ion::Struct(fields) => fields.iter().find(|(k, _)| *k == field).map(|(_, v)| v),
            _ => None,
        }
    }
}

struct IonReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    budget: usize,
}

impl IonReader<'_> {
    fn top(&mut self) -> Option<(Vec<u32>, Ion)> {
        loop {
            if self.bytes.get(self.pos..self.pos + 4) == Some(BVM) {
                self.pos += 4;
                continue;
            }
            let end = self.bytes.len();
            let (annotations, value) = self.value(end, 0)?;
            if let Some(value) = value {
                return Some((annotations, value));
            }
        }
    }

    fn byte(&mut self, end: usize) -> Option<u8> {
        if self.pos >= end {
            return None;
        }
        let b = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn varuint(&mut self, end: usize) -> Option<u64> {
        let mut value = 0u64;
        for _ in 0..10 {
            let b = self.byte(end)?;
            value = value.checked_mul(128)? | u64::from(b & 0x7F);
            if b & 0x80 != 0 {
                return Some(value);
            }
        }
        None
    }

    fn uint(&mut self, len: usize, end: usize) -> Option<u64> {
        if len > 8 {
            self.pos = self.pos.checked_add(len).filter(|&p| p <= end)?;
            return None;
        }
        let mut value = 0u64;
        for _ in 0..len {
            value = (value << 8) | u64::from(self.byte(end)?);
        }
        Some(value)
    }

    fn value(&mut self, end: usize, depth: u8) -> Option<(Vec<u32>, Option<Ion>)> {
        if depth > MAX_ION_DEPTH || self.budget == 0 {
            return None;
        }
        self.budget -= 1;
        let descriptor = self.byte(end)?;
        let kind = descriptor >> 4;
        let low = descriptor & 0x0F;
        if low == 15 {
            return Some((Vec::new(), Some(if kind == 1 { Ion::Bool(false) } else { Ion::Null })));
        }
        if kind == 1 {
            return Some((Vec::new(), Some(Ion::Bool(low == 1))));
        }
        let len = if low == 14 || (kind == 13 && low == 1) { usize::try_from(self.varuint(end)?).ok()? } else { usize::from(low) };
        let stop = self.pos.checked_add(len).filter(|&s| s <= end)?;
        let value = match kind {
            0 => {
                self.pos = stop;
                return Some((Vec::new(), None));
            }
            2 | 3 => {
                let magnitude = self.uint(len, stop);
                match magnitude.and_then(|m| i64::try_from(m).ok()) {
                    Some(m) if kind == 3 => Ion::Int(-m),
                    Some(m) => Ion::Int(m),
                    None => Ion::Other,
                }
            }
            7 => match self.uint(len, stop).and_then(|v| u32::try_from(v).ok()) {
                Some(id) => Ion::Symbol(id),
                None => Ion::Other,
            },
            8 => {
                let text = self.bytes.get(self.pos..stop)?;
                Ion::String(String::from_utf8_lossy(text).into_owned())
            }
            11 | 12 => {
                let mut items = Vec::new();
                while self.pos < stop {
                    let (_, item) = self.value(stop, depth + 1)?;
                    items.extend(item);
                }
                Ion::List(items)
            }
            13 => {
                let mut fields = Vec::new();
                while self.pos < stop {
                    let name = u32::try_from(self.varuint(stop)?).ok()?;
                    let (_, item) = self.value(stop, depth + 1)?;
                    if let Some(item) = item {
                        fields.push((name, item));
                    }
                }
                Ion::Struct(fields)
            }
            14 => {
                let annotations_len = usize::try_from(self.varuint(stop)?).ok()?;
                let annotations_end = self.pos.checked_add(annotations_len).filter(|&e| e <= stop)?;
                let mut annotations = Vec::new();
                while self.pos < annotations_end {
                    annotations.push(u32::try_from(self.varuint(annotations_end)?).ok()?);
                }
                let (_, inner) = self.value(stop, depth + 1)?;
                self.pos = stop;
                return Some((annotations, inner));
            }
            15 => return None,
            _ => Ion::Other,
        };
        self.pos = stop;
        Some((Vec::new(), Some(value)))
    }
}

#[cfg(test)]
#[path = "../../test/kfx.rs"]
mod tests;
