use super::{chm, kfx};
use crate::{picture, read_at, read_head, Cover, Field, Found, Section, MAX_ENTRY_BYTES, MAX_TEXT_BYTES};
use std::fs::File;
use std::path::Path;

const HEADER_LEN: usize = 78;
const RECORD_ENTRY_LEN: usize = 8;
const MAX_RECORD0_BYTES: usize = 1 << 20;
const MAX_EXTH_RECORDS: usize = 4096;
const IMAGE_SCAN_RECORDS: u32 = 64;
const PDF_SCAN_RECORDS: usize = 1024;
const EREADER_SCAN_RECORDS: usize = 1024;
const MSVC_MAGICS: [&[u8]; 2] = [b"Microsoft C/C++ MSF 7.00", b"Microsoft C/C++ program database 2.00"];
const NO_INDEX: u32 = u32::MAX;

pub(super) fn read(file: &mut File, path: &Path) -> Option<Found> {
    let head = read_head(file, 16)?;
    if kfx::sniff(&head) {
        return kfx::read(file, path);
    }
    let len = file.metadata().ok()?.len();
    let db = Database::open(file, len)?;
    let mut found = Found::default();
    match (&db.kind, &db.creator) {
        (b"BOOK", b"MOBI") => {
            if !mobi(file, &db, &mut found) {
                found.field(Section::Book, Field::Title, db.title().replace('_', " "));
                found.field(Section::Book, Field::Format, "MOBI");
            }
        }
        (b"TEXt", b"REAd") => {
            if !mobi(file, &db, &mut found) {
                palmdoc(file, &db, &mut found);
            }
        }
        (b"TEXt", b"TlDc") => palmdoc(file, &db, &mut found),
        (b"PNRd" | b"PNPd", b"PPrs") => ereader(file, &db, &mut found),
        (b"Data", b"Plkr") => {
            found.field(Section::Book, Field::Title, db.title());
            found.field(Section::Book, Field::Format, "Plucker");
        }
        _ => {
            if !db.plain_codes() || db.name.is_empty() {
                return None;
            }
            found.field(Section::Book, Field::Title, db.title());
            let code = format!("Palm database ({}/{})", String::from_utf8_lossy(&db.kind), String::from_utf8_lossy(&db.creator));
            found.field(Section::Book, Field::Format, code);
        }
    }
    Some(found)
}

struct Database {
    name: Vec<u8>,
    kind: [u8; 4],
    creator: [u8; 4],
    offsets: Vec<u64>,
    len: u64,
}

impl Database {
    fn open(file: &mut File, len: u64) -> Option<Database> {
        let head = read_at(file, 0, HEADER_LEN)?;
        if MSVC_MAGICS.iter().any(|m| head.starts_with(m)) {
            return None;
        }
        let name_end = head.get(..32)?.iter().position(|&b| b == 0)?;
        let name = head.get(..name_end)?.to_vec();
        if name.iter().any(|&b| b < 0x20 || b == 0x7F) {
            return None;
        }
        let kind: [u8; 4] = head.get(60..64)?.try_into().ok()?;
        let creator: [u8; 4] = head.get(64..68)?.try_into().ok()?;
        if !kind.iter().chain(creator.iter()).all(|b| (0x20..0x7F).contains(b)) {
            return None;
        }
        let count = usize::from(be16(&head, 76)?);
        if count == 0 {
            return None;
        }
        let list_len = count.checked_mul(RECORD_ENTRY_LEN)?;
        let data_start = (HEADER_LEN + list_len) as u64;
        if data_start > len {
            return None;
        }
        let list = read_at(file, HEADER_LEN as u64, list_len)?;
        let mut offsets = Vec::with_capacity(count);
        let mut last = data_start;
        for entry in list.chunks_exact(RECORD_ENTRY_LEN) {
            let offset = u64::from(be32(entry, 0)?);
            if offset < last || offset > len {
                return None;
            }
            offsets.push(offset);
            last = offset;
        }
        Some(Database { name, kind, creator, offsets, len })
    }

    fn count(&self) -> usize {
        self.offsets.len()
    }

    fn span(&self, index: usize) -> Option<(u64, u64)> {
        let start = *self.offsets.get(index)?;
        let end = self.offsets.get(index.checked_add(1)?).copied().unwrap_or(self.len);
        Some((start, end.checked_sub(start)?))
    }

    fn record(&self, file: &mut File, index: usize, max: usize) -> Option<Vec<u8>> {
        let (start, size) = self.span(index)?;
        let take = usize::try_from(size).ok()?.min(max);
        read_at(file, start, take)
    }

    fn title(&self) -> String {
        chm::ansi(&self.name, 1252).unwrap_or_default()
    }

    fn plain_codes(&self) -> bool {
        self.kind.iter().chain(self.creator.iter()).all(|b| b.is_ascii_alphanumeric() || b" _-.".contains(b))
    }
}

fn compression_name(code: u16) -> Option<&'static str> {
    match code {
        2 => Some("PalmDOC"),
        17480 => Some("HUFF/CDIC"),
        _ => None,
    }
}

fn palmdoc(file: &mut File, db: &Database, found: &mut Found) {
    found.field(Section::Book, Field::Title, db.title());
    found.field(Section::Book, Field::Format, "PalmDOC");
    if let Some(name) = db.record(file, 0, 16).and_then(|r| be16(&r, 0)).and_then(compression_name) {
        found.field(Section::Book, Field::Compression, name);
    }
}

fn ereader(file: &mut File, db: &Database, found: &mut Found) {
    found.field(Section::Book, Field::Title, db.title());
    found.field(Section::Book, Field::Format, "eReader");
    match db.record(file, 0, 16).and_then(|r| be16(&r, 0)) {
        Some(2) => found.field(Section::Book, Field::Compression, "PalmDOC"),
        Some(10) => found.field(Section::Book, Field::Compression, "zlib"),
        Some(260 | 272) => found.field(Section::Book, Field::Drm, "eReader"),
        _ => {}
    }
    found.cover = ereader_cover(file, db).map(Cover::Encoded);
}

fn ereader_cover(file: &mut File, db: &Database) -> Option<Vec<u8>> {
    let mut first = None;
    for index in 1..db.count().min(EREADER_SCAN_RECORDS) {
        let Some(head) = db.record(file, index, 128) else { continue };
        if !head.starts_with(b"PNG ") {
            continue;
        }
        let Some(at) = head.windows(4).position(|w| w == b"\x89PNG") else { continue };
        let name = head.get(4..at).unwrap_or_default().to_ascii_lowercase();
        let named_cover = name.windows(5).any(|w| w == b"cover");
        if named_cover || first.is_none() {
            first = Some((index, at));
        }
        if named_cover {
            break;
        }
    }
    let (index, at) = first?;
    let bytes = db.record(file, index, MAX_ENTRY_BYTES as usize)?;
    Some(bytes.get(at..)?.to_vec())
}

struct Exth<'a> {
    records: Vec<(u32, &'a [u8])>,
}

impl<'a> Exth<'a> {
    fn parse(rec: &'a [u8], at: usize) -> Exth<'a> {
        let mut records = Vec::new();
        if rec.get(at..at.saturating_add(4)) != Some(b"EXTH".as_slice()) {
            return Exth { records };
        }
        let total = be32(rec, at + 4).map_or(0, |v| v as usize);
        let end = at.saturating_add(total).min(rec.len());
        let count = be32(rec, at + 8).map_or(0, |v| v as usize).min(MAX_EXTH_RECORDS);
        let mut pos = at + 12;
        for _ in 0..count {
            let (Some(kind), Some(size)) = (be32(rec, pos), be32(rec, pos + 4)) else { break };
            let size = size as usize;
            if size < 8 {
                break;
            }
            let Some(stop) = pos.checked_add(size).filter(|&s| s <= end) else { break };
            if let Some(data) = rec.get(pos + 8..stop) {
                records.push((kind, data));
            }
            pos = stop;
        }
        Exth { records }
    }

    fn all(&self, kind: u32) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.records.iter().filter(move |(k, _)| *k == kind).map(|(_, d)| *d)
    }

    fn number(&self, kind: u32) -> Option<u32> {
        let data = self.all(kind).next()?;
        if data.len() != 4 {
            return None;
        }
        be32(data, 0).filter(|&v| v != NO_INDEX)
    }
}

struct MobiHeader<'a> {
    rec: &'a [u8],
    end: usize,
    encryption: u16,
    compression: u16,
    text_records: u16,
    encoding: u32,
    version: u32,
    first_image: Option<u32>,
    exth: Exth<'a>,
}

impl<'a> MobiHeader<'a> {
    fn parse(rec: &'a [u8]) -> Option<MobiHeader<'a>> {
        if rec.get(16..20) != Some(b"MOBI".as_slice()) {
            return None;
        }
        let end = (be32(rec, 20)? as usize).checked_add(16)?;
        let field = |at: usize| if at + 4 <= end { be32(rec, at) } else { None };
        let exth_flags = field(128).unwrap_or(0);
        let exth = if exth_flags & 0x40 != 0 { Exth::parse(rec, end) } else { Exth { records: Vec::new() } };
        Some(MobiHeader {
            rec,
            end,
            encryption: be16(rec, 12).unwrap_or(0),
            compression: be16(rec, 0).unwrap_or(0),
            text_records: be16(rec, 8).unwrap_or(0),
            encoding: field(28).unwrap_or(1252),
            version: field(36).unwrap_or(0),
            first_image: field(108).filter(|&v| v != NO_INDEX && v != 0),
            exth,
        })
    }

    fn text(&self, bytes: &[u8]) -> Option<String> {
        if self.encoding == 65001 {
            Some(String::from_utf8_lossy(bytes).into_owned())
        } else {
            chm::ansi(bytes, 1252)
        }
    }

    fn full_name(&self) -> Option<String> {
        if self.end < 92 {
            return None;
        }
        let offset = be32(self.rec, 84)? as usize;
        let len = be32(self.rec, 88)? as usize;
        let bytes = self.rec.get(offset..offset.checked_add(len)?)?;
        self.text(bytes).filter(|t| !t.trim().is_empty())
    }

    fn locale(&self) -> Option<u32> {
        if self.end < 96 {
            return None;
        }
        be32(self.rec, 92).filter(|&v| v != 0)
    }

    fn strings(&self, kind: u32) -> Vec<String> {
        self.exth.all(kind).filter_map(|d| self.text(d)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    }

    fn string(&self, kind: u32) -> Option<String> {
        self.strings(kind).into_iter().next()
    }
}

fn mobi(file: &mut File, db: &Database, found: &mut Found) -> bool {
    let Some(rec) = db.record(file, 0, MAX_RECORD0_BYTES) else { return false };
    let Some(header) = MobiHeader::parse(&rec) else { return false };
    let title = header.string(503).or_else(|| header.full_name()).unwrap_or_else(|| db.title().replace('_', " "));
    found.field(Section::Book, Field::Title, title);
    found.field(Section::Book, Field::Authors, header.strings(100).join(", "));
    if let Some(v) = header.string(101) {
        found.field(Section::Book, Field::Publisher, v);
    }
    if let Some(v) = header.string(106) {
        found.field(Section::Book, Field::Published, date(&v));
    }
    if let Some(v) = header.string(524).or_else(|| header.locale().and_then(chm::lcid_tag)) {
        found.field(Section::Book, Field::Language, v);
    }
    found.field(Section::Book, Field::Genre, header.strings(105).join(", "));
    if let Some(v) = header.string(104) {
        found.field(Section::Book, Field::Isbn, v);
    }
    let asins: Vec<String> = [113, 504].into_iter().filter_map(|kind| header.string(kind)).collect();
    for v in &asins {
        found.field(Section::Book, Field::Identifier, v);
    }
    if let Some(v) = header.string(112).filter(|s| !asins.iter().any(|a| s.ends_with(a.as_str()))) {
        found.field(Section::Book, Field::Identifier, v);
    }
    if let Some(v) = header.string(103) {
        found.field(Section::Book, Field::Description, strip_markup(&v));
    }
    if let Some(v) = header.string(109) {
        found.field(Section::Book, Field::Rights, v);
    }
    found.field(Section::Book, Field::Producer, header.strings(108).join(", "));
    if let Some(v) = header.string(527).filter(|v| !v.eq_ignore_ascii_case("ltr") && !v.eq_ignore_ascii_case("default")) {
        found.field(Section::Book, Field::ReadingDirection, v);
    }
    let boundary = header.exth.number(121).map(|v| v as usize).filter(|&v| v > 0 && v < db.count());
    let format = if has_pdf(file, db, header.text_records) {
        "Print Replica (AZW4)"
    } else if header.version >= 8 {
        "KF8 (AZW3)"
    } else if boundary.is_some() {
        "MOBI + KF8"
    } else {
        "MOBI"
    };
    found.field(Section::Book, Field::Format, format);
    if let Some(name) = compression_name(header.compression) {
        found.field(Section::Book, Field::Compression, name);
    }
    match header.encryption {
        1 => found.field(Section::Book, Field::Drm, "Mobipocket (old scheme)"),
        2 => found.field(Section::Book, Field::Drm, "Mobipocket"),
        _ => {}
    }
    let mut bases: Vec<u32> = header.first_image.into_iter().collect();
    if let Some(at) = boundary {
        if let Some(kf8) = db.record(file, at, MAX_RECORD0_BYTES) {
            if let Some(first) = MobiHeader::parse(&kf8).and_then(|h| h.first_image) {
                bases.push(first);
                bases.extend(u32::try_from(at).ok().and_then(|at| first.checked_add(at)));
            }
        }
    }
    found.cover = mobi_cover(file, db, &bases, &header.exth).map(Cover::Encoded);
    true
}

fn has_pdf(file: &mut File, db: &Database, text_records: u16) -> bool {
    let start = usize::from(text_records) + 1;
    (start..db.count().min(start + PDF_SCAN_RECORDS)).any(|i| db.record(file, i, 4).is_some_and(|h| h == b"%PDF"))
}

fn is_image(bytes: &[u8]) -> bool {
    matches!(picture::sniff(bytes), Some("jpeg" | "png" | "gif"))
}

fn image_record(file: &mut File, db: &Database, index: u32) -> Option<Vec<u8>> {
    let index = usize::try_from(index).ok()?;
    let head = db.record(file, index, 8)?;
    if !is_image(&head) {
        return None;
    }
    db.record(file, index, MAX_ENTRY_BYTES as usize)
}

fn mobi_cover(file: &mut File, db: &Database, bases: &[u32], exth: &Exth) -> Option<Vec<u8>> {
    for &base in bases {
        for kind in [201, 202] {
            if let Some(index) = exth.number(kind).and_then(|o| base.checked_add(o)) {
                if let Some(bytes) = image_record(file, db, index) {
                    return Some(bytes);
                }
            }
        }
    }
    let base = *bases.first()?;
    (base..base.saturating_add(IMAGE_SCAN_RECORDS)).find_map(|i| image_record(file, db, i))
}

pub(super) fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

pub(super) fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

pub(super) fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

pub(super) fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

pub(super) fn le64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

pub(super) fn date(value: &str) -> String {
    let v = value.trim();
    let b = v.as_bytes();
    let digits = |from: usize, to: usize| b.get(from..to).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    if digits(0, 4) && b.get(4) == Some(&b'-') && digits(5, 7) && b.get(7) == Some(&b'-') && digits(8, 10) {
        v.get(..10).unwrap_or(v).to_string()
    } else {
        v.to_string()
    }
}

pub(super) fn strip_markup(value: &str) -> String {
    let mut out = String::with_capacity(value.len().min(MAX_TEXT_BYTES));
    let mut rest = value;
    while let Some(c) = rest.chars().next() {
        if out.len() >= MAX_TEXT_BYTES {
            break;
        }
        match c {
            '<' => {
                rest = rest.find('>').and_then(|e| rest.get(e + 1..)).unwrap_or("");
                out.push(' ');
            }
            '&' => {
                let end = rest.char_indices().take(12).find(|&(_, c)| c == ';').map(|(i, _)| i);
                match end.and_then(|e| Some((e, entity(rest.get(1..e)?)?))) {
                    Some((e, ch)) => {
                        out.push(ch);
                        rest = rest.get(e + 1..).unwrap_or("");
                    }
                    None => {
                        out.push('&');
                        rest = rest.get(1..).unwrap_or("");
                    }
                }
            }
            _ => {
                out.push(c);
                rest = rest.get(c.len_utf8()..).unwrap_or("");
            }
        }
    }
    out
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => num.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

#[cfg(test)]
#[path = "../../test/palm.rs"]
mod tests;
