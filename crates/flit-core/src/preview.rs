pub mod document;
mod formats;
pub mod html;
pub mod json;
pub use formats::{build_file, has_source, is_html, is_json};
pub mod mail;
pub mod markdown;
pub mod notebook;
pub mod pdf;
pub mod syntax;

use crate::hash::FxHashMap;
use crate::listing::attr;
use crate::name;
use crate::path::FsPath;
use crate::provider::GenToken;
use crate::render::Rect;
use crate::ui::Bitmap;
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use syntax::{Syntax, SYNTAXES};

pub const TEXT_CHARS: usize = 10_000;
pub const TEXT_BYTES: usize = 64 * 1024;
pub const RTF_BYTES: usize = 1 << 20;
pub const SNIFF_LIMIT: u64 = 500 * 1024;
pub const IMAGE_PX: u32 = 1600;
pub const RASTER_PX: u32 = 8192;
const RASTER_PIXELS: u64 = 16 << 20;
pub const COPY_PX: u32 = 16384;
pub const IMAGE_FILE_LIMIT: u64 = 256 << 20;
pub const POSTER_PX: u32 = 256;
pub const FOLDER_SCAN: usize = 20_000;
pub const MAX_PROPS: usize = 120;
pub const FOLDER_ROWS: usize = 2_000;
pub const PRETTY_FILE_LIMIT: u64 = 8 << 20;

pub(crate) fn lowercase_contains(text: &str, query: &str, scratch: &mut String) -> bool {
    if text.is_ascii() {
        if query.len() > text.len() || !query.is_ascii() {
            return false;
        }
        scratch.clear();
        if text.len() >= 64 * 1024 {
            scratch.reserve_exact(text.len());
        }
        scratch.push_str(text);
        scratch.make_ascii_lowercase();
    } else if text.len() >= 4096 || text.contains('Σ') {
        return text.to_lowercase().contains(query);
    } else {
        scratch.clear();
        scratch.reserve(text.len());
        scratch.extend(text.chars().flat_map(char::to_lowercase));
    }
    scratch.contains(query)
}

pub fn raster_dimensions(width: u32, height: u32, limit: u32) -> (u32, u32) {
    let side = width.max(height).max(1);
    let scale = (limit.clamp(1, COPY_PX) as f64 / side as f64).min(1.0);
    let (w, h) = (((width as f64 * scale).round() as u32).max(1), ((height as f64 * scale).round() as u32).max(1));
    if limit > RASTER_PX || u64::from(w) * u64::from(h) <= RASTER_PIXELS {
        return (w, h);
    }
    let shrink = (RASTER_PIXELS as f64 / (width as f64 * height as f64)).sqrt().min(scale);
    (((width as f64 * shrink) as u32).max(1), ((height as f64 * shrink) as u32).max(1))
}

pub fn reduced_raster(b: &Bitmap, size: u32) -> Option<Bitmap> {
    if b.width == 0 || b.height == 0 || b.width.checked_mul(b.height)?.checked_mul(4)? as usize > b.rgba.len() {
        return None;
    }
    let (w, h) = raster_dimensions(b.width, b.height, size);
    if (w, h) == (b.width, b.height) {
        return None;
    }
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let (y0, y1) = (y * b.height / h, ((y + 1) * b.height / h).max(y * b.height / h + 1));
        for x in 0..w {
            let (x0, x1) = (x * b.width / w, ((x + 1) * b.width / w).max(x * b.width / w + 1));
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                let row = &b.rgba[(sy * b.width * 4) as usize..][..(b.width * 4) as usize];
                for px in row[(x0 * 4) as usize..(x1 * 4) as usize].as_chunks::<4>().0 {
                    for c in 0..4 {
                        sum[c] += px[c] as u32;
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            rgba.extend(sum.map(|s| (s / n) as u8));
        }
    }
    Some(Bitmap { width: w, height: h, rgba })
}

pub fn icon_png(bytes: &[u8]) -> Option<&[u8]> {
    let count = match bytes {
        [0, 0, 1 | 2, 0, lo, hi, ..] => usize::from(u16::from_le_bytes([*lo, *hi])),
        _ => return None,
    };
    let side = |v: u8| if v == 0 { 256 } else { u32::from(v) };
    (0..count)
        .filter_map(|i| {
            let entry = bytes.get(6 + 16 * i..6 + 16 * (i + 1))?;
            let len = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
            let at = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
            let image = bytes.get(at..at.checked_add(len)?)?;
            image.starts_with(b"\x89PNG\r\n\x1a\n").then_some((side(entry[0]) * side(entry[1]), image))
        })
        .max_by_key(|&(area, _)| area)
        .map(|(_, image)| image)
}

pub fn raster_may_be_reduced(width: u32, height: u32, limit: u32) -> bool {
    width.max(height) >= limit || (u64::from(width) + 1).saturating_mul(u64::from(height) + 1) >= RASTER_PIXELS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrettyFormat {
    Json,
    Yaml,
    Toml,
    Xml,
}

impl PrettyFormat {
    pub fn for_ext(ext: &[u8]) -> Option<Self> {
        if is_json(kind(ext)) && !json::relaxed(ext) && !json::records(ext) {
            return Some(Self::Json);
        }
        [(b"yaml".as_slice(), Self::Yaml), (b"yml", Self::Yaml), (b"toml", Self::Toml), (b"xml", Self::Xml)].into_iter().find_map(|(suffix, format)| ext.eq_ignore_ascii_case(suffix).then_some(format))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrettyError {
    Invalid,
    TooLarge,
    Unavailable,
}

pub const IMAGES: &[&str] = &["jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "dib", "tif", "tiff", "ico", "webp", "heic", "heif", "avif", "jxr", "wdp", "dds", "jxl"];
const RAW: &[&[u8]] = &[b"dng", b"cr2", b"nef", b"nrw", b"arw", b"sr2", b"pef", b"rw2", b"orf"];

pub const BOOKS: &[&str] = &["epub", "kepub", "fb2", "fbz", "fb3", "xps", "oxps", "cbz", "cbr", "cb7", "cbt", "mobi", "azw", "azw3", "azw4", "prc", "pdb", "kfx", "lrf", "lit", "chm", "djvu", "djv"];

fn listed(list: &[&str], ext: &[u8]) -> bool {
    list.iter().any(|s| ext.eq_ignore_ascii_case(s.as_bytes()))
}

pub fn is_raw(ext: &[u8]) -> bool {
    RAW.iter().any(|s| ext.eq_ignore_ascii_case(s))
}

pub fn is_picture(ext: &[u8]) -> bool {
    listed(IMAGES, ext) || is_raw(ext) || is_svg(ext) || ext.eq_ignore_ascii_case(b"cr3")
}

pub fn is_video(ext: &[u8]) -> bool {
    listed(VIDEO, ext)
}

pub fn is_book(ext: &[u8]) -> bool {
    listed(BOOKS, ext)
}

pub fn is_svg(ext: &[u8]) -> bool {
    ext.eq_ignore_ascii_case(b"svg") || ext.eq_ignore_ascii_case(b"svgz")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SvgBackground {
    #[default]
    Checker,
    White,
    Black,
}

impl SvgBackground {
    pub(super) const ALL: [Self; 3] = [Self::Checker, Self::White, Self::Black];

    pub(super) fn label(self) -> crate::i18n::S {
        use crate::i18n::S;
        match self {
            Self::Checker => S::PreviewSvgChecker,
            Self::White => S::PreviewSvgWhite,
            Self::Black => S::PreviewSvgBlack,
        }
    }
}
const AUDIO: &[&str] = &["mp3", "wav", "wma", "flac", "m4a", "aac", "ogg", "oga", "opus", "aif", "aiff", "amr", "ac3", "m4b", "mka", "weba", "alac", "ape", "wv", "caf", "mid", "midi", "dts", "eac3"];
const VIDEO: &[&str] = &["mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm", "mpg", "mpeg", "3gp", "3g2", "m2ts", "mts", "asf", "ogv", "flv", "vob", "m2v", "m2t", "divx", "f4v"];
const TEXT: &[&str] = &[
    "txt",
    "log",
    "csv",
    "tsv",
    "nfo",
    "diz",
    "srt",
    "vtt",
    "lst",
    "text",
    "readme",
    "gitignore",
    "gitattributes",
    "m3u",
    "m3u8",
    "cue",
    "pls",
    "ass",
    "ssa",
    "smi",
    "lrc",
    "sbv",
    "ics",
    "vcs",
    "vcf",
    "vcard",
    "sha1",
    "sha256",
    "sha512",
    "md5",
    "sfv",
    "crc",
    "out",
    "err",
    "trace",
    "org",
    "adoc",
    "asciidoc",
    "po",
    "pot",
    "service",
    "timer",
    "mount",
    "rules",
    "apacheconf",
    "hcl",
    "tf",
    "tfvars",
    "zig",
    "nim",
    "v",
    "vhd",
    "elm",
    "pas",
    "jl",
    "tcl",
    "sol",
    "gd",
    "glsl",
    "hlsl",
];
const MARKDOWN: &[&str] = &["md", "markdown", "mdown", "mkd", "mdx"];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Folder,
    Image,
    Text,
    Code(u8),
    Markdown,
    Rtf,
    Source,
    Audio,
    Video,
    Other,
}

pub fn waits_for_download(attrs: u32) -> bool {
    attrs & (attr::DIR | attr::VOLUME) == 0 && attrs & attr::NOT_LOCAL != 0
}

pub fn kind(ext: &[u8]) -> Kind {
    let e = name::display(ext).to_ascii_lowercase();
    let is = |list: &[&str]| list.contains(&e.as_str());
    match () {
        _ if is(IMAGES) => Kind::Image,
        _ if is(AUDIO) => Kind::Audio,
        _ if is(VIDEO) => Kind::Video,
        _ if is(TEXT) => Kind::Text,
        _ if is(MARKDOWN) => Kind::Markdown,
        _ if e == "rtf" => Kind::Rtf,
        _ => syntax::by_ext(&e).map_or(Kind::Other, Kind::Code),
    }
}

pub fn kind_of(file_name: &[u8]) -> Kind {
    let ext = &file_name[file_name.len() - name::ext_len(file_name)..];
    match kind(ext) {
        Kind::Text | Kind::Other => syntax::by_file_name(&name::display(file_name)).map_or_else(|| kind(ext), Kind::Code),
        k => k,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Plain,
    Dim,
    Keyword,
    String,
    Comment,
    Number,
    Link,
    Added,
    Removed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub start: u32,
    pub end: u32,
    pub tone: Tone,
    pub bold: bool,
    pub mono: bool,
    pub strike: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Block {
    Body,
    Heading(u8),
    Code,
    Quote,
    Item { depth: u8 },
    Rule,
    Table(usize),
    Footnote,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Alignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Table {
    pub align: Vec<Alignment>,
    pub rows: Vec<Vec<Range<u32>>>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Para {
    pub block: Block,
    pub quote_depth: u8,
    pub runs: Range<u32>,
}

#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ArchiveRow {
    pub name: String,
    pub dir: bool,
    pub size: Option<u64>,
    pub mode: Option<u16>,
}

#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ArchivePreview {
    pub format: crate::archive::Format,
    pub packed: u64,
    pub unpacked: Option<u64>,
    pub rows: Vec<ArchiveRow>,
    pub truncated: bool,
}

impl ArchivePreview {
    pub fn into_doc(self) -> Option<Doc> {
        let mut doc = Doc { wrap: true, truncated: self.truncated, ..Default::default() };
        let mut remaining = TEXT_CHARS;
        for row in &self.rows {
            remaining = remaining.checked_sub(row.name.chars().count() + 1 + usize::from(row.dir))?;
            if row.name.is_empty() || row.name.contains(['\n', '\r', '\0']) || row.mode.is_some_and(|mode| mode > 0o7777) || row.dir && row.size.is_some() {
                return None;
            }
            doc.run(&row.name, Tone::Plain, false, true);
            if row.dir {
                doc.run("/", Tone::Plain, false, true);
            }
            doc.para(Block::Body);
        }
        doc.archive = Some(Box::new(self));
        Some(doc)
    }
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Doc {
    pub html: Option<Box<html::Summary>>,
    pub links: Vec<(Range<u32>, String)>,
    pub json_error: Option<json::Error>,
    pub archive: Option<Box<ArchivePreview>>,
    pub text: String,
    pub runs: Vec<Run>,
    pub paras: Vec<Para>,
    pub tables: Vec<Table>,
    pub mono: bool,
    pub wrap: bool,
    pub truncated: bool,
    pub encoding: &'static str,
}

impl Doc {
    fn open_start(&self) -> u32 {
        self.paras.last().map_or(0, |p| p.runs.end)
    }

    pub fn run(&mut self, s: &str, tone: Tone, bold: bool, mono: bool) {
        self.styled_run(s, tone, bold, mono, false);
    }

    fn styled_run(&mut self, s: &str, tone: Tone, bold: bool, mono: bool, strike: bool) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len() as u32;
        self.text.push_str(s);
        let end = self.text.len() as u32;
        let open = self.runs.len() > self.open_start() as usize;
        match self.runs.last_mut() {
            Some(r) if open && r.end == start && r.tone == tone && r.bold == bold && r.mono == mono && r.strike == strike => r.end = end,
            _ => self.runs.push(Run { start, end, tone, bold, mono, strike }),
        }
    }

    pub fn para(&mut self, block: Block) {
        self.para_with_quote_depth(block, u8::from(block == Block::Quote));
    }

    fn para_with_quote_depth(&mut self, block: Block, quote_depth: u8) {
        let start = self.open_start();
        self.paras.push(Para { block, quote_depth, runs: start..self.runs.len() as u32 });
    }

    pub fn run_text(&self, r: &Run) -> &str {
        &self.text[r.start as usize..r.end as usize]
    }

    fn highlighted(&mut self, line: &str, syn: &Syntax, state: &mut Option<u8>, spans: &mut Vec<(u32, u32, Tone)>) {
        spans.clear();
        syntax::highlight(syn, line, state, spans);
        for &(a, b, tone) in spans.iter() {
            self.run(&line[a as usize..b as usize], tone, false, true);
        }
    }
}

pub fn expand_tabs(line: &str, out: &mut String) {
    let mut col = 0;
    for c in line.chars() {
        if c == '\t' {
            let n = 4 - col % 4;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else if c != '\r' {
            out.push(c);
            col += 1;
        }
    }
}

pub fn limit_chars(s: &mut String, max: usize) -> bool {
    match s.char_indices().nth(max) {
        Some((at, _)) => {
            s.truncate(at);
            true
        }
        None => false,
    }
}

fn utf8(b: &[u8], cut: bool) -> Option<Cow<'_, str>> {
    match std::str::from_utf8(b) {
        Ok(s) => Some(Cow::Borrowed(s)),
        Err(e) if e.error_len().is_none() && (cut || !b[..e.valid_up_to()].is_ascii()) => Some(String::from_utf8_lossy(&b[..e.valid_up_to()])),
        Err(_) => None,
    }
}

fn damaged_utf8(b: &[u8]) -> bool {
    let (letters, damage) = b.utf8_chunks().fold((0, 0), |(letters, damage), c| (letters + c.valid().chars().filter(|c| !c.is_ascii()).count(), damage + usize::from(!c.invalid().is_empty())));
    letters > damage
}

fn utf16(b: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    char::decode_utf16(b.as_chunks::<2>().0.iter().map(|&c| unit(c))).map(|r| r.unwrap_or('\u{FFFD}')).collect()
}

pub fn decode(b: &[u8]) -> (Cow<'_, str>, &'static str) {
    match b {
        [0xFF, 0xFE, r @ ..] => return (utf16(r, u16::from_le_bytes).into(), "UTF-16 LE"),
        [0xFE, 0xFF, r @ ..] => return (utf16(r, u16::from_be_bytes).into(), "UTF-16 BE"),
        [0xEF, 0xBB, 0xBF, r @ ..] => return (utf8(r, true).unwrap_or_else(|| String::from_utf8_lossy(r)), "UTF-8 BOM"),
        _ => {}
    }
    let cut = b.len() == TEXT_BYTES;
    if let Some(text) = utf8(b, cut) {
        return (text, "UTF-8");
    }
    if damaged_utf8(b) {
        return (String::from_utf8_lossy(b), "");
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(b, !cut);
    let encoding = detector.guess(None, Utf8Detection::Deny);
    (encoding.decode_without_bom_handling(b).0, encoding.name())
}

pub fn straight_rgba(rgba: &[u8]) -> Vec<u8> {
    let unmix = |c: u8, a: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
    rgba.as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| match p[3] {
            0 => [0, 0, 0, 0],
            255 => [p[0], p[1], p[2], 255],
            a => [unmix(p[0], a), unmix(p[1], a), unmix(p[2], a), a],
        })
        .collect()
}

pub fn looks_binary(b: &[u8]) -> bool {
    if b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    let head = &b[..b.len().min(8192)];
    let control = head.iter().filter(|&&c| c < 0x20 && !matches!(c, b'\t' | b'\n' | b'\r' | 0x0C | 0x1B)).count();
    head.contains(&0) || control * 20 > head.len()
}

fn text_prefix(src: &str) -> (&str, bool) {
    match src.char_indices().nth(TEXT_CHARS) {
        Some((end, _)) => (&src[..end], true),
        None => (src, false),
    }
}

pub fn text_doc(src: &str, code: Option<u8>) -> Doc {
    let (text, truncated) = text_prefix(src);
    let mut d = Doc { mono: true, wrap: code.is_none_or(|k| SYNTAXES[k as usize].prose), truncated, ..Default::default() };
    let (mut line, mut state, mut spans) = (String::new(), None, Vec::new());
    for raw in text.split('\n') {
        line.clear();
        expand_tabs(raw, &mut line);
        match code {
            Some(k) => d.highlighted(&line, &SYNTAXES[k as usize], &mut state, &mut spans),
            None => d.run(&line, Tone::Plain, false, true),
        }
        d.para(if code.is_some() { Block::Code } else { Block::Body });
    }
    d
}

pub const HEX_ROWS: usize = 120;
pub const HEX_BYTES: usize = HEX_ROWS * 16;

pub fn hex_doc(bytes: &[u8], total: u64) -> Doc {
    use std::fmt::Write;

    let shown = &bytes[..bytes.len().min(HEX_BYTES)];
    let mut d = Doc { mono: true, truncated: total > shown.len() as u64, encoding: "HEX", ..Default::default() };
    let mut cell = String::with_capacity(16);
    for (row, chunk) in shown.chunks(16).enumerate() {
        cell.clear();
        let _ = write!(cell, "{:08X}  ", row * 16);
        d.run(&cell, Tone::Dim, false, true);
        for i in 0..16 {
            if let Some(&b) = chunk.get(i) {
                cell.clear();
                let _ = write!(cell, "{b:02X} ");
                d.run(&cell, if b == 0 { Tone::Dim } else { Tone::Plain }, false, true);
            } else {
                d.run("   ", Tone::Plain, false, true);
            }
            if i == 7 {
                d.run(" ", Tone::Plain, false, true);
            }
        }
        cell.clear();
        cell.extend(chunk.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' }));
        d.run(" ", Tone::Plain, false, true);
        d.run(&cell, Tone::String, false, true);
        d.para(Block::Code);
    }
    d
}

pub fn markdown_doc(src: &str) -> Doc {
    let (text, truncated) = text_prefix(src);
    Doc { truncated, ..markdown::markdown(text) }
}

pub fn build(kind: Kind, bytes: &[u8]) -> Doc {
    let kind = match kind {
        Kind::Text => syntax::by_shebang(bytes).map_or(kind, Kind::Code),
        k => k,
    };
    if kind == Kind::Rtf {
        return Doc { encoding: "RTF", ..text_doc(&rtf_text(bytes), None) };
    }
    let (text, encoding) = decode(bytes);
    let doc = match kind {
        Kind::Markdown => markdown_doc(&text),
        Kind::Code(k) => text_doc(&text, Some(k)),
        _ => text_doc(&text, None),
    };
    Doc { encoding, ..doc }
}

impl Doc {
    pub fn para_text(&self, k: usize) -> impl Iterator<Item = &str> {
        self.paras.get(k).map_or(0..0, |p| p.runs.clone()).map(|r| self.run_text(&self.runs[r as usize]))
    }
}

fn code_page(number: i64) -> &'static Encoding {
    match number {
        866 => encoding_rs::IBM866,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        10000 => encoding_rs::MACINTOSH,
        20866 => encoding_rs::KOI8_R,
        65001 => encoding_rs::UTF_8,
        n => Encoding::for_label(format!("windows-{n}").as_bytes()).unwrap_or(encoding_rs::WINDOWS_1252),
    }
}

const RTF_SKIP: &[&str] = &[
    "fonttbl",
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "object",
    "header",
    "footer",
    "headerl",
    "headerr",
    "footerl",
    "footerr",
    "footnote",
    "fldinst",
    "themedata",
    "colorschememapping",
    "datastore",
    "xmlnstbl",
    "listtable",
    "listoverridetable",
    "rsidtbl",
    "generator",
    "latentstyles",
    "filetbl",
    "revtbl",
    "pgdsctbl",
    "mmathPr",
    "wgrffmtfilter",
    "xe",
    "tc",
];

const MAX_CHAR_BYTES: usize = 4;

struct Rtf {
    out: String,
    chars: usize,
    skip_fallback: u32,
    high: Option<u16>,
    encoding: &'static Encoding,
    bytes: Vec<u8>,
}

impl Rtf {
    fn put(&mut self, c: char, hidden: bool) {
        if self.skip_fallback > 0 {
            self.skip_fallback -= 1;
        } else if !hidden {
            self.flush();
            self.out.push(c);
            self.chars += 1;
        }
    }

    fn byte(&mut self, c: u8, hidden: bool) {
        if self.skip_fallback > 0 {
            self.skip_fallback -= 1;
        } else if !hidden {
            self.bytes.push(c);
        }
    }

    fn flush(&mut self) {
        if !self.bytes.is_empty() {
            let text = self.encoding.decode_without_bom_handling(&self.bytes).0;
            self.chars += text.chars().count();
            self.out.push_str(&text);
            self.bytes.clear();
        }
    }

    fn unit(&mut self, u: u16, hidden: bool) {
        match (self.high.take(), u) {
            (None, 0xD800..=0xDBFF) => self.high = Some(u),
            (Some(h), 0xDC00..=0xDFFF) => self.put(char::decode_utf16([h, u]).next().and_then(Result::ok).unwrap_or('\u{FFFD}'), hidden),
            (_, u) => self.put(char::from_u32(u as u32).unwrap_or('\u{FFFD}'), hidden),
        }
    }
}

pub fn rtf_text(b: &[u8]) -> String {
    let mut r = Rtf { out: String::new(), chars: 0, skip_fallback: 0, high: None, encoding: encoding_rs::WINDOWS_1252, bytes: Vec::new() };
    let (mut hidden, mut uc, mut stack) = (false, 1u32, Vec::new());
    let mut i = 0;
    while i < b.len() && r.chars + r.bytes.len() / MAX_CHAR_BYTES < TEXT_CHARS {
        match b[i] {
            b'{' => {
                stack.push((hidden, uc));
                i += 1;
            }
            b'}' => {
                (hidden, uc) = stack.pop().unwrap_or((false, 1));
                i += 1;
            }
            b'\r' | b'\n' => i += 1,
            b'\\' => {
                i += 1;
                let Some(&c) = b.get(i) else { break };
                if !c.is_ascii_alphabetic() {
                    i += 1;
                    match c {
                        b'\'' => {
                            let v = b.get(i..i + 2).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
                            i += 2;
                            if let Some(v) = v {
                                r.byte(v, hidden);
                            }
                        }
                        b'*' => hidden = true,
                        b'~' => r.put('\u{A0}', hidden),
                        b'_' => r.put('-', hidden),
                        b'\r' | b'\n' => r.put('\n', hidden),
                        b'-' => {}
                        other => r.byte(other, hidden),
                    }
                    continue;
                }
                let start = i;
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let word = std::str::from_utf8(&b[start..i]).unwrap_or("");
                let num_start = i;
                if b.get(i) == Some(&b'-') {
                    i += 1;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                let param: Option<i64> = std::str::from_utf8(&b[num_start..i]).ok().and_then(|s| s.parse().ok());
                if b.get(i) == Some(&b' ') {
                    i += 1;
                }
                match word {
                    "par" | "line" | "sect" | "row" | "page" => r.put('\n', hidden),
                    "tab" | "cell" => r.put('\t', hidden),
                    "emdash" => r.put('\u{2014}', hidden),
                    "endash" => r.put('\u{2013}', hidden),
                    "bullet" => r.put('\u{2022}', hidden),
                    "lquote" => r.put('\u{2018}', hidden),
                    "rquote" => r.put('\u{2019}', hidden),
                    "ldblquote" => r.put('\u{201C}', hidden),
                    "rdblquote" => r.put('\u{201D}', hidden),
                    "ansicpg" => {
                        r.flush();
                        r.encoding = code_page(param.unwrap_or(0));
                    }
                    "uc" => uc = param.unwrap_or(1).clamp(0, 8) as u32,
                    "u" => {
                        r.unit(param.unwrap_or(0) as i16 as u16, hidden);
                        r.skip_fallback = uc;
                    }
                    "bin" => i = i.saturating_add(param.unwrap_or(0).max(0) as usize),
                    w if RTF_SKIP.contains(&w) => hidden = true,
                    _ => {}
                }
            }
            c => {
                r.byte(c, hidden);
                i += 1;
            }
        }
    }
    r.flush();
    r.out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderSummary {
    pub dirs: u64,
    pub files: u64,
    pub bytes: u64,
    pub hidden: u64,
    pub newest: i64,
    pub types: Vec<(String, u64)>,
    pub complete: bool,
    pub entries: Vec<FolderItem>,
    counts: FxHashMap<String, u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderItem {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub modified: i64,
}

impl FolderSummary {
    pub fn add(&mut self, name: &[u8], dir: bool, hidden: bool, size: u64, modified: i64) {
        self.hidden += hidden as u64;
        self.newest = self.newest.max(modified);
        if self.entries.len() < FOLDER_ROWS {
            self.entries.push(FolderItem { name: name::display(name).into_owned(), dir, size, modified });
        }
        if dir {
            self.dirs += 1;
            return;
        }
        self.files += 1;
        self.bytes += size;
        let ext = &name[name.len() - name::ext_len(name)..];
        let mut scratch = Default::default();
        let key = name::lowercase_ascii_ext(name::display(ext), &mut scratch);
        if let Some(count) = self.counts.get_mut(key.as_ref()) {
            *count += 1;
        } else {
            self.counts.insert(key.into_owned(), 1);
        }
    }

    pub fn finish(mut self, complete: bool) -> Self {
        let types = crate::query_attrs::top_counts(std::mem::take(&mut self.counts).into_iter().collect(), 5);
        let mut entries = std::mem::take(&mut self.entries);
        entries.sort_by_cached_key(|e| (!e.dir, e.name.to_lowercase()));
        Self { types, complete, entries, ..self }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropGroup {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub enum PreviewData {
    Json(json::Tree),
    Doc(Doc),
    Image(Bitmap),
    Folder(FolderSummary),
    Media { video: bool, poster: Option<Bitmap> },
    Handler(String),
    Basic { poster: Option<Bitmap>, note: Option<Note> },
    Props(Vec<PropGroup>),
    Pdf(pdf::Document),
    Facts { poster: Option<Bitmap>, groups: Vec<PropGroup> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    Message(String),
    Archived,
    CannotPlay(String),
    Shortcut(String),
    TooLarge,
    OnlineOnly,
    FromWeb,
}

impl Note {
    pub fn text(&self) -> String {
        use crate::i18n::S;
        match self {
            Note::Message(m) => m.clone(),
            Note::Archived => S::PreviewArchived.t().to_owned(),
            Note::CannotPlay(error) => crate::tr!(S::PreviewCannotPlay, error = error),
            Note::Shortcut(target) => crate::tr!(S::PreviewShortcut, target = target),
            Note::TooLarge => S::PreviewTooLarge.t().to_owned(),
            Note::OnlineOnly => S::PreviewOnlineOnly.t().to_owned(),
            Note::FromWeb => S::PreviewFromWeb.t().to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PreviewRequest {
    pub gen: u64,
    pub cancel: GenToken,
    pub path: FsPath,
    pub kind: Kind,
    pub size: u64,
    pub details: bool,
    pub px: u32,
    pub style: crate::fmt::Style,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Hosted {
    Handler(String),
    Media { video: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MediaCmd {
    Play,
    Pause,
    Seek(f64),
    Volume(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostCmd {
    Show { gen: u64, what: Hosted, path: FsPath, rect: Option<Rect>, volume: f32, bg: u32 },
    Place(Option<Rect>),
    Hole(Option<Rect>),
    Media(MediaCmd),
    Close,
}

#[derive(Clone, Default)]
pub struct Frames(Arc<Mutex<Option<(u64, Bitmap)>>>);

impl Frames {
    pub fn put(&self, gen: u64, frame: Bitmap) -> bool {
        self.slot().replace((gen, frame)).is_none()
    }

    pub fn take(&self) -> Option<(u64, Bitmap)> {
        self.slot().take()
    }

    fn slot(&self) -> MutexGuard<'_, Option<(u64, Bitmap)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl PartialEq for Frames {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Frames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Frames")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostEvent {
    Ready { gen: u64, ms: u32 },
    Failed { gen: u64, message: String },
    FromWeb { gen: u64 },
    Media { gen: u64, position: f64, duration: f64, playing: bool },
    Metadata { gen: u64, rows: Vec<(crate::i18n::S, String)> },
    Frame(Frames),
    Released { gen: u64 },
    Hung { gen: u64, handler: String },
}

pub fn elf_program(head: &[u8]) -> bool {
    read_elf_program(&mut std::io::Cursor::new(head))
}

pub fn read_elf_program(reader: &mut (impl std::io::Read + std::io::Seek)) -> bool {
    use std::io::SeekFrom;

    let mut header = [0; 64];
    if reader.read_exact(&mut header[..52]).is_err() || &header[..4] != b"\x7fELF" || !matches!(header[4], 1 | 2) || !matches!(header[5], 1 | 2) {
        return false;
    }
    let wide = header[4] == 2;
    if wide && reader.read_exact(&mut header[52..]).is_err() {
        return false;
    }
    let little = header[5] == 1;
    let number = |bytes: &[u8]| -> u64 {
        if little {
            bytes.iter().rev().fold(0, |n, &b| n << 8 | u64::from(b))
        } else {
            bytes.iter().fold(0, |n, &b| n << 8 | u64::from(b))
        }
    };
    match number(&header[16..18]) {
        2 => return true,
        3 => {}
        _ => return false,
    }
    let (offset, stride, count, word) = if wide { (number(&header[32..40]), number(&header[54..56]), number(&header[56..58]), 8) } else { (number(&header[28..32]), number(&header[42..44]), number(&header[44..46]), 4) };
    if stride != if wide { 56 } else { 32 } || count > 128 || reader.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    let mut entry = [0; 56];
    let mut dynamic = None;
    for _ in 0..count {
        if reader.read_exact(&mut entry[..stride as usize]).is_err() {
            return false;
        }
        match number(&entry[..4]) {
            3 => return true,
            2 => dynamic = Some((number(&entry[word..word * 2]), number(&entry[word * 4..word * 5]))),
            _ => {}
        }
    }
    let Some((offset, size)) = dynamic else { return false };
    if reader.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    for _ in 0..(size / (2 * word as u64)).min(256) {
        if reader.read_exact(&mut entry[..word * 2]).is_err() {
            break;
        }
        match number(&entry[..word]) {
            0 => break,
            0x6fff_fffb => return number(&entry[word..word * 2]) & 0x0800_0000 != 0,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
#[path = "../test/preview.rs"]
mod tests;
