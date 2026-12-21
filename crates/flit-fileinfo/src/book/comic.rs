use super::zipped::{parse, picture_of, Element, Zipped};
use crate::{read_head, Cover, Field, Found, Section, MAX_ENTRY_BYTES, MAX_TEXT_BYTES};
use flit_core::sort::{encode_key, CaseMode};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

const IMAGES: &[&str] = &["jpg", "jpeg", "jpe", "png", "gif", "webp", "bmp", "avif", "jxl", "tif", "tiff", "heic"];
const COVER_WINDOW: usize = 5;
const MAX_PEOPLE: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Container {
    Zip,
    Rar,
    SevenZ,
    Tar,
}

fn sniff(head: &[u8]) -> Option<Container> {
    match head {
        [b'P', b'K', 3 | 5 | 7, 4 | 6 | 8, ..] => Some(Container::Zip),
        [b'R', b'a', b'r', b'!', 0x1A, 0x07, ..] => Some(Container::Rar),
        [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, ..] => Some(Container::SevenZ),
        _ if head.get(257..262) == Some(b"ustar") => Some(Container::Tar),
        _ => None,
    }
}

enum Source<'a, R: Read + Seek> {
    Zip(Zipped<R>),
    Archive(&'a Path),
}

impl<R: Read + Seek> Source<'_, R> {
    fn read(&mut self, entry: &Entry, cap: u64) -> Option<Vec<u8>> {
        match self {
            Source::Zip(z) => z.read_index(entry.index, cap),
            Source::Archive(path) => flit_archive::read_member(path, &entry.name, cap).ok(),
        }
    }
}

struct Entry {
    index: usize,
    name: String,
    path: String,
}

impl Entry {
    fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    fn extension(&self) -> String {
        self.file_name().rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase()).unwrap_or_default()
    }
}

pub(super) fn read(file: &mut File, path: &Path, _ext: &str) -> Option<Found> {
    let head = read_head(file, 512)?;
    let container = sniff(&head)?;
    if container == Container::Zip {
        let zip = Zipped::open(BufReader::new(file))?;
        let names = zip.names().to_vec();
        return read_from(Source::Zip(zip), names, container);
    }
    let names = flit_archive::members(path).ok()?.into_iter().map(|m| m.name).collect();
    read_from(Source::<BufReader<&mut File>>::Archive(path), names, container)
}

fn visible(path: &str) -> bool {
    !path.ends_with('/') && path.split('/').all(|part| !part.starts_with('.') && !part.eq_ignore_ascii_case("__MACOSX"))
}

fn sort_images(images: &mut [&Entry]) {
    images.sort_by_cached_key(|entry| {
        let bytes = entry.path.as_bytes();
        let mut key = Vec::with_capacity(bytes.len());
        encode_key(bytes, CaseMode::Insensitive, &mut key);
        (key, bytes)
    });
}

fn read_from<R: Read + Seek>(mut source: Source<'_, R>, names: Vec<String>, container: Container) -> Option<Found> {
    let entries: Vec<Entry> = names.into_iter().enumerate().map(|(index, name)| Entry { index, path: name.replace('\\', "/").trim_start_matches('/').to_owned(), name }).filter(|e| visible(&e.path)).collect();
    let mut images: Vec<&Entry> = entries.iter().filter(|e| IMAGES.contains(&e.extension().as_str())).collect();
    sort_images(&mut images);
    let mut found = Found::default();
    let info = |file: &str| entries.iter().filter(|e| e.file_name().eq_ignore_ascii_case(file)).min_by_key(|e| e.path.matches('/').count());
    let comic_info = info("ComicInfo.xml").and_then(|e| source.read(e, MAX_TEXT_BYTES as u64)).and_then(|b| parse(&b)).filter(|x| x.is("ComicInfo"));
    let comet = if comic_info.is_none() { info("CoMet.xml").and_then(|e| source.read(e, MAX_TEXT_BYTES as u64)).and_then(|b| parse(&b)).filter(|x| x.is("comet")) } else { None };
    if let Some(x) = &comic_info {
        fill_comic_info(x, &mut found);
    } else if let Some(x) = &comet {
        fill_comet(x, &mut found);
    }
    if !images.is_empty() {
        found.field(Section::Book, Field::Images, images.len().to_string());
    }
    let format = match container {
        Container::Zip => "CBZ",
        Container::Rar => "CBR",
        Container::SevenZ => "CB7",
        Container::Tar => "CBT",
    };
    found.field(Section::Book, Field::Format, format);
    found.cover = cover(&mut source, &images);
    Some(found)
}

fn cover<R: Read + Seek>(source: &mut Source<'_, R>, images: &[&Entry]) -> Option<Cover> {
    let window = images.get(..images.len().min(COVER_WINDOW))?;
    let named = window.iter().position(|e| e.file_name().to_lowercase().contains("cover"));
    let first = named.and_then(|n| window.get(n)).copied();
    first.into_iter().chain(window.iter().copied().filter(|e| first.is_none_or(|f| f.index != e.index))).filter(|e| matches!(e.extension().as_str(), "jpg" | "jpeg" | "jpe" | "png" | "gif")).find_map(|e| source.read(e, MAX_ENTRY_BYTES).and_then(picture_of))
}

fn text(x: &Element, name: &str) -> Option<String> {
    let t = x.child(name)?.text();
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn people(values: impl Iterator<Item = String>) -> String {
    let mut list: Vec<String> = Vec::new();
    for v in values {
        for name in v.split([',', ';']).map(str::trim).filter(|n| !n.is_empty()) {
            if list.len() < MAX_PEOPLE && !list.iter().any(|l| l == name) {
                list.push(name.to_owned());
            }
        }
    }
    list.join(", ")
}

fn published(year: Option<String>, month: Option<String>, day: Option<String>) -> Option<String> {
    let num = |v: Option<String>| v.and_then(|v| v.trim().parse::<u32>().ok());
    let (y, m, d) = (num(year)?, num(month).filter(|m| (1..=12).contains(m)), num(day).filter(|d| (1..=31).contains(d)));
    if y == 0 || y > 9999 {
        return None;
    }
    Some(match (m, d) {
        (Some(m), Some(d)) => format!("{y:04}-{m:02}-{d:02}"),
        (Some(m), None) => format!("{y:04}-{m:02}"),
        _ => format!("{y:04}"),
    })
}

fn fill_comic_info(x: &Element, found: &mut Found) {
    let put = |found: &mut Found, field: Field, v: &str| found.field(Section::Book, field, v);
    let number = text(x, "Number");
    let count = text(x, "Count").filter(|c| c != "-1" && c != "0");
    let series = text(x, "Series");
    if let Some(t) = text(x, "Title") {
        put(found, Field::Title, &t);
    }
    if let Some(s) = &series {
        put(found, Field::Series, &super::zipped::series(s, number.as_deref()));
    }
    match (&number, &count) {
        (Some(n), Some(c)) => put(found, Field::Number, &format!("{n} / {c}")),
        (Some(n), None) if series.is_none() => put(found, Field::Number, n),
        _ => {}
    }
    if let Some(v) = text(x, "Volume").filter(|v| v != "-1") {
        put(found, Field::Volume, &v);
    }
    put(found, Field::Authors, &people(text(x, "Writer").into_iter()));
    put(found, Field::Illustrators, &people(["Penciller", "Artist", "Inker", "Colorist", "CoverArtist"].iter().filter_map(|n| text(x, n))));
    put(found, Field::Translators, &people(text(x, "Translator").into_iter()));
    if let Some(p) = text(x, "Publisher") {
        put(found, Field::Publisher, &p);
    }
    if let Some(p) = published(text(x, "Year"), text(x, "Month"), text(x, "Day")) {
        put(found, Field::Published, &p);
    }
    for (field, name) in [(Field::Language, "LanguageISO"), (Field::Genre, "Genre"), (Field::Characters, "Characters")] {
        if let Some(v) = text(x, name) {
            put(found, field, &v);
        }
    }
    if let Some(p) = text(x, "PageCount").filter(|p| p != "0") {
        put(found, Field::Pages, &p);
    }
    if let Some(s) = text(x, "Summary") {
        put(found, Field::Description, &super::zipped::strip_markup(&s));
    }
}

fn fill_comet(x: &Element, found: &mut Found) {
    let put = |found: &mut Found, field: Field, v: &str| found.field(Section::Book, field, v);
    let all = |name: &str| x.elements().filter(|e| e.is(name)).map(Element::text).collect::<Vec<_>>();
    if let Some(t) = text(x, "title") {
        put(found, Field::Title, &t);
    }
    if let Some(s) = text(x, "series") {
        put(found, Field::Series, &super::zipped::series(&s, text(x, "issue").as_deref()));
    }
    if let Some(v) = text(x, "volume") {
        put(found, Field::Volume, &v);
    }
    put(found, Field::Authors, &people(all("writer").into_iter()));
    put(found, Field::Illustrators, &people(["penciller", "inker", "colorist", "coverDesigner"].iter().flat_map(|n| all(n))));
    if let Some(p) = text(x, "publisher") {
        put(found, Field::Publisher, &p);
    }
    if let Some(d) = text(x, "date") {
        put(found, Field::Published, &super::zipped::date(&d));
    }
    put(found, Field::Genre, &people(all("genre").into_iter()));
    put(found, Field::Characters, &people(all("character").into_iter()));
    if let Some(v) = text(x, "language") {
        put(found, Field::Language, &v);
    }
    if let Some(v) = text(x, "pages") {
        put(found, Field::Pages, &v);
    }
    if let Some(v) = text(x, "isbn") {
        put(found, Field::Isbn, &v);
    }
    if let Some(v) = text(x, "rights") {
        put(found, Field::Rights, &v);
    }
    if let Some(v) = text(x, "description") {
        put(found, Field::Description, &super::zipped::strip_markup(&v));
    }
}

#[cfg(test)]
#[path = "../../test/comic.rs"]
mod tests;
