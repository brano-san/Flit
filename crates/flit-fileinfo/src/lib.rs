use flit_core::ui::Bitmap;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

mod book;
mod cert;
mod der;
mod exe;
mod sqlite;
pub mod picture;

pub const MAX_ENTRY_BYTES: u64 = 48 << 20;
pub const MAX_TEXT_BYTES: usize = 8 << 20;
pub const MAX_VALUE_CHARS: usize = 600;
pub const YES: &str = "Yes";
pub const NO: &str = "No";
pub const PRESENT: &str = "Present";
pub const REMOVED: &str = "Removed";
pub const STATIC: &str = "Static";
pub const DYNAMIC: &str = "Dynamic";
pub const LITTLE_ENDIAN: &str = "Little-endian";
pub const BIG_ENDIAN: &str = "Big-endian";
pub const WITH_DEBUG_INFO: &str = "Present, with debug info";
pub const ATTACHED: &str = "Attached";
pub const DETACHED: &str = "Detached";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Book,
    Program,
    Certificate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field {
    Title,
    Authors,
    Translators,
    Illustrators,
    Series,
    Publisher,
    Published,
    Modified,
    Language,
    Genre,
    Pages,
    Isbn,
    Identifier,
    Description,
    Rights,
    Producer,
    Format,
    Drm,
    PageSize,
    Resolution,
    Images,
    Number,
    Volume,
    Characters,
    FileDescription,
    Product,
    Company,
    FileVersion,
    ProductVersion,
    Copyright,
    Trademarks,
    OriginalName,
    InternalName,
    Comments,
    Architecture,
    BinaryKind,
    Subsystem,
    Runtime,
    Built,
    MinimumOs,
    EntryPoint,
    ExecutionLevel,
    UiAccess,
    DpiAware,
    LongPaths,
    SupportedOs,
    Signature,
    Signer,
    SignedAt,
    Interpreter,
    SoName,
    RunPath,
    BuildId,
    Stripped,
    Linking,
    Endianness,
    Compression,
    ReadingDirection,
    DefaultTopic,
    Topics,
    Subject,
    Keywords,
    Created,
    Issuer,
    ValidFrom,
    ValidTo,
    SerialNumber,
    PublicKey,
    ThumbprintSha1,
    ThumbprintSha256,
    SelfSigned,
    Certificates,
    Digest,
    SignedContent,
    PrivateKey,
    KeyId,
    IssuedTo,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Label {
    Field(Field),
    Text(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Section {
    Book,
    Program,
    Manifest,
    Signature,
    Dependencies,
    DelayedDependencies,
    Exports,
    Resources,
    Icons,
    Contents,
    Certificate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub section: Section,
    pub rows: Vec<(Label, String)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Info {
    pub groups: Vec<Group>,
    pub cover: Option<Bitmap>,
}

pub enum Cover {
    Encoded(Vec<u8>),
    Decoded(Bitmap),
}

#[derive(Default)]
pub struct Found {
    pub groups: Vec<Group>,
    pub cover: Option<Cover>,
}

impl Found {
    pub fn group(&mut self, section: Section) -> &mut Vec<(Label, String)> {
        let at = match self.groups.iter().position(|g| g.section == section) {
            Some(at) => at,
            None => {
                self.groups.push(Group { section, rows: Vec::new() });
                self.groups.len() - 1
            }
        };
        &mut self.groups[at].rows
    }

    pub fn field(&mut self, section: Section, field: Field, value: impl AsRef<str>) {
        let value = tidy(value.as_ref());
        if value.is_empty() {
            return;
        }
        let rows = self.group(section);
        if !rows.iter().any(|(l, v)| *l == Label::Field(field) && *v == value) {
            rows.push((Label::Field(field), value));
        }
    }

    pub fn text(&mut self, section: Section, label: impl Into<String>, value: impl AsRef<str>) {
        let label = tidy(&label.into());
        if !label.is_empty() {
            let value = tidy(value.as_ref());
            self.group(section).push((Label::Text(label), value));
        }
    }
}

pub fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_VALUE_CHARS * 4));
    let mut chars = 0;
    for word in s.split_whitespace() {
        if chars >= MAX_VALUE_CHARS {
            out.push('…');
            break;
        }
        if !out.is_empty() {
            out.push(' ');
            chars += 1;
        }
        for c in word.chars().filter(|c| !c.is_control()) {
            if chars >= MAX_VALUE_CHARS {
                break;
            }
            out.push(c);
            chars += 1;
        }
    }
    out
}

pub fn kind(ext: &[u8]) -> Option<Kind> {
    let ext = ext.to_ascii_lowercase();
    if book::handles(&ext) {
        Some(Kind::Book)
    } else if exe::handles(&ext) {
        Some(Kind::Program)
    } else if cert::handles(&ext) {
        Some(Kind::Certificate)
    } else {
        None
    }
}

pub fn kind_of_name(file_name: &[u8]) -> Option<Kind> {
    if exe::compressed_module(file_name) {
        return Some(Kind::Program);
    }
    let dot = file_name.iter().rposition(|&b| b == b'.')?;
    kind(file_name.get(dot + 1..)?)
}

pub fn read(path: &Path, cover_px: u32) -> Option<Info> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let mut file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let found = if book::handles(ext.as_bytes()) {
        book::read(&mut file, path, &ext)
    } else if cert::handles(ext.as_bytes()) {
        cert::read(&mut file, path)
    } else {
        let known = exe::handles(ext.as_bytes()) || path.file_name().is_some_and(|name| exe::compressed_module(name.to_string_lossy().as_bytes()));
        exe::read(&mut file, &ext, known)
    }?;
    let cover = match found.cover {
        Some(Cover::Encoded(bytes)) if cover_px > 0 => picture::decode(&bytes, cover_px),
        Some(Cover::Decoded(bitmap)) if cover_px > 0 => Some(picture::fit(bitmap, cover_px)),
        _ => None,
    };
    let groups: Vec<Group> = found.groups.into_iter().filter(|g| !g.rows.is_empty()).collect();
    (cover.is_some() || !groups.is_empty()).then_some(Info { groups, cover })
}

pub fn document(path: &Path) -> Option<flit_core::preview::document::Extract> {
    use flit_core::preview::document::Extract;
    let mut file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    if read_head(&mut file, sqlite::MAGIC.len())?.starts_with(sqlite::MAGIC) {
        return sqlite::read(&mut file).map(Extract::Database);
    }
    book::epub_text(&mut file).map(Extract::Book)
}

pub fn read_at(file: &mut (impl Read + Seek), offset: u64, len: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = Vec::with_capacity(len.min(64 << 10));
    file.take(len as u64).read_to_end(&mut buf).ok()?;
    (buf.len() == len).then_some(buf)
}

pub fn read_head(file: &mut (impl Read + Seek), max: usize) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut buf = Vec::new();
    file.take(max as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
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
#[path = "../test/lib.rs"]
mod tests;
