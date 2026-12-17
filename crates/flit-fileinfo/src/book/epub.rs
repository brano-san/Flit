use super::zipped::{date, decode_document, percent_decode, resolve, series, strip_markup, Element, Zipped};
use crate::{tidy, MAX_TEXT_BYTES};
use flit_core::preview::document::{Book as BookText, MAX_CONTENTS};
use crate::{Cover, Field, Found, Section};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

const MAX_PEOPLE: usize = 64;

pub(super) fn read(file: &mut File, path: &Path) -> Option<Found> {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let kobo = name.ends_with(".kepub") || name.ends_with(".kepub.epub");
    let mut zip = Zipped::open(BufReader::new(file))?;
    read_from(&mut zip, kobo)
}

struct Item {
    id: String,
    href: String,
    media: String,
    properties: String,
}

#[derive(Default)]
struct Book {
    titles: Vec<(String, Option<String>)>,
    authors: Vec<String>,
    translators: Vec<String>,
    illustrators: Vec<String>,
    producers: Vec<String>,
    publisher: Option<String>,
    published: Option<String>,
    created: Option<String>,
    modified: Option<String>,
    languages: Vec<String>,
    subjects: Vec<String>,
    isbn: Option<String>,
    identifiers: Vec<String>,
    description: Option<String>,
    rights: Option<String>,
    series: Option<(String, Option<String>)>,
    cover_meta: Option<String>,
}

pub(super) fn read_from<R: Read + Seek>(zip: &mut Zipped<R>, kobo: bool) -> Option<Found> {
    let opf_path = package_path(zip)?;
    let opf = zip.xml(&opf_path)?;
    if !opf.is("package") {
        return None;
    }
    let manifest = manifest(&opf, &opf_path);
    let book = opf.child("metadata").or_else(|| opf.find("metadata")).map(metadata).unwrap_or_default();
    let mut found = Found::default();
    let f = &mut found;
    let put = |f: &mut Found, field: Field, v: &str| f.field(Section::Book, field, v);
    let title = book.titles.iter().find(|(_, kind)| kind.as_deref() == Some("main")).or_else(|| book.titles.first());
    if let Some((t, _)) = title {
        put(f, Field::Title, t);
    }
    for (field, people) in [(Field::Authors, &book.authors), (Field::Translators, &book.translators), (Field::Illustrators, &book.illustrators)] {
        put(f, field, &join(people));
    }
    if let Some((name, index)) = &book.series {
        put(f, Field::Series, &series(name, index.as_deref()));
    }
    let published = book.published.clone().or_else(|| book.created.clone());
    for (field, value) in [(Field::Publisher, &book.publisher), (Field::Published, &published), (Field::Modified, &book.modified)] {
        if let Some(v) = value {
            put(f, field, v);
        }
    }
    put(f, Field::Language, &join(&book.languages));
    put(f, Field::Genre, &join(&book.subjects));
    if let Some(isbn) = &book.isbn {
        put(f, Field::Isbn, isbn);
    }
    put(f, Field::Identifier, &join(&book.identifiers));
    for (field, value) in [(Field::Description, &book.description), (Field::Rights, &book.rights)] {
        if let Some(v) = value {
            put(f, field, v);
        }
    }
    put(f, Field::Producer, &join(&book.producers));
    let version = opf.attr("version").map(str::trim).filter(|v| !v.is_empty());
    let format = match version {
        Some(v) if v.starts_with('2') => "EPUB 2.0".to_owned(),
        Some(v) => format!("EPUB {v}"),
        None => "EPUB".to_owned(),
    };
    put(f, Field::Format, &if kobo { format!("Kobo {format}") } else { format });
    if let Some(drm) = drm(zip) {
        put(f, Field::Drm, drm);
    }
    found.cover = cover(zip, &opf, &opf_path, &manifest, book.cover_meta.as_deref());
    Some(found)
}

fn join(list: &[String]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for v in list.iter().map(|v| v.trim()).filter(|v| !v.is_empty()) {
        if !seen.contains(&v) {
            seen.push(v);
        }
    }
    seen.join(", ")
}

fn package_path<R: Read + Seek>(zip: &mut Zipped<R>) -> Option<String> {
    let from_container = zip.xml("META-INF/container.xml").and_then(|c| {
        let mut roots = Vec::new();
        c.find_all("rootfile", &mut roots);
        let chosen = roots.iter().find(|r| r.attr("media-type").is_some_and(|m| m.contains("oebps-package"))).or(roots.first());
        chosen.and_then(|r| r.attr("full-path")).map(|p| p.trim().trim_start_matches('/').to_owned())
    });
    match from_container {
        Some(p) if zip.has(&p) => Some(p),
        Some(p) if zip.has(&percent_decode(&p)) => Some(percent_decode(&p)),
        _ => zip.names().iter().find(|n| n.to_ascii_lowercase().ends_with(".opf")).cloned(),
    }
}

fn manifest(opf: &Element, opf_path: &str) -> Vec<Item> {
    let Some(m) = opf.child("manifest").or_else(|| opf.find("manifest")) else { return Vec::new() };
    m.elements()
        .filter(|e| e.is("item"))
        .filter_map(|e| {
            Some(Item { id: e.attr("id").unwrap_or("").trim().to_owned(), href: resolve(opf_path, e.attr("href")?)?, media: e.attr("media-type").unwrap_or("").trim().to_ascii_lowercase(), properties: e.attr("properties").unwrap_or("").to_ascii_lowercase() })
        })
        .collect()
}

type Refines = Vec<(String, String, String)>;

fn refined<'a>(refines: &'a Refines, id: Option<&str>, property: &str) -> Option<&'a str> {
    let id = id?.trim();
    if id.is_empty() {
        return None;
    }
    refines.iter().find(|(target, prop, _)| target == id && prop.eq_ignore_ascii_case(property)).map(|(_, _, v)| v.as_str())
}

fn person(book: &mut Book, e: &Element, refines: &Refines, text: &str) {
    let creator = e.is("creator");
    let role = e.attr("role").or_else(|| refined(refines, e.attr("id"), "role")).map(|r| r.trim().to_ascii_lowercase());
    let role = role.or_else(|| creator.then(|| "aut".to_owned()));
    let list = match role.as_deref() {
        Some("aut") => &mut book.authors,
        Some("trl") => &mut book.translators,
        Some("ill" | "art") => &mut book.illustrators,
        Some("bkp") => &mut book.producers,
        _ => return,
    };
    if list.len() < MAX_PEOPLE {
        list.push(text.to_owned());
    }
}

fn dated(book: &mut Book, e: &Element, text: &str) {
    let value = date(text);
    if value.is_empty() {
        return;
    }
    let slot = match e.attr("event").map(str::to_ascii_lowercase).as_deref() {
        Some("modification") => &mut book.modified,
        Some("creation") => &mut book.created,
        _ => &mut book.published,
    };
    slot.get_or_insert(value);
}

fn metadata(meta: &Element) -> Book {
    let mut book = Book::default();
    let refines: Refines = meta
        .elements()
        .filter(|e| e.is("meta"))
        .filter_map(|e| {
            let target = e.attr("refines")?.trim().trim_start_matches('#').to_owned();
            let property = e.attr("property")?.trim().to_owned();
            Some((target, property, e.text().trim().to_owned()))
        })
        .collect();
    let mut calibre_series: Option<String> = None;
    let mut calibre_index: Option<String> = None;
    let mut collection: Option<(String, Option<String>)> = None;
    for e in meta.elements() {
        let id = e.attr("id");
        let text = e.text();
        let text = text.trim();
        let name = e.name.to_ascii_lowercase();
        if text.is_empty() && name != "meta" {
            continue;
        }
        match name.as_str() {
            "title" => book.titles.push((text.to_owned(), refined(&refines, id, "title-type").map(str::to_ascii_lowercase))),
            "creator" | "contributor" => person(&mut book, e, &refines, text),
            "publisher" => {
                book.publisher.get_or_insert_with(|| text.to_owned());
            }
            "date" => dated(&mut book, e, text),
            "language" if book.languages.len() < MAX_PEOPLE => book.languages.push(text.to_owned()),
            "subject" if book.subjects.len() < MAX_PEOPLE => book.subjects.push(text.to_owned()),
            "identifier" => identifier(&mut book, text, e.attr("scheme").or_else(|| refined(&refines, id, "identifier-type"))),
            "description" => {
                book.description.get_or_insert_with(|| strip_markup(text));
            }
            "rights" => {
                book.rights.get_or_insert_with(|| text.to_owned());
            }
            "meta" => {
                let content = e.attr("content").map(str::trim).unwrap_or("");
                match e.attr("name").map(str::trim) {
                    Some("calibre:series") if !content.is_empty() => calibre_series = Some(content.to_owned()),
                    Some("calibre:series_index") if !content.is_empty() => calibre_index = Some(content.to_owned()),
                    Some("cover") if !content.is_empty() => book.cover_meta = Some(content.to_owned()),
                    _ => {}
                }
                match e.attr("property").map(str::trim) {
                    Some("dcterms:modified") if e.attr("refines").is_none() => {
                        let value = date(text);
                        if !value.is_empty() {
                            book.modified = Some(value);
                        }
                    }
                    Some("belongs-to-collection") if collection.is_none() && !text.is_empty() => {
                        let kind = refined(&refines, id, "collection-type");
                        if kind.is_none_or(|k| k.eq_ignore_ascii_case("series")) {
                            collection = Some((text.to_owned(), refined(&refines, id, "group-position").map(str::to_owned)));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    book.series = calibre_series.map(|s| (s, calibre_index)).or(collection);
    book
}

pub(super) fn isbn_digits(s: &str) -> Option<String> {
    let digits: String = s.chars().filter(|c| !matches!(c, '-' | ' ')).collect();
    let ok = match digits.len() {
        10 => {
            let sum = digits.chars().enumerate().try_fold(0u32, |sum, (i, c)| {
                let v = if i == 9 && (c == 'X' || c == 'x') { 10 } else { c.to_digit(10)? };
                Some(sum + v * (10 - i as u32))
            });
            sum.is_some_and(|s| s % 11 == 0)
        }
        13 => {
            let sum = digits.chars().enumerate().try_fold(0u32, |sum, (i, c)| Some(sum + c.to_digit(10)? * if i % 2 == 0 { 1 } else { 3 }));
            sum.is_some_and(|s| s % 10 == 0) && (digits.starts_with("978") || digits.starts_with("979"))
        }
        _ => false,
    };
    ok.then_some(digits)
}

fn identifier(book: &mut Book, value: &str, scheme: Option<&str>) {
    let scheme = scheme.map(str::trim).unwrap_or("");
    let lower = value.to_ascii_lowercase();
    let bare = ["urn:isbn:", "isbn:"].iter().find_map(|p| lower.starts_with(p).then(|| value.get(p.len()..).unwrap_or("").trim()));
    if scheme.eq_ignore_ascii_case("isbn") || scheme == "15" || bare.is_some() || isbn_digits(value).is_some() {
        let isbn = bare.unwrap_or(value);
        book.isbn.get_or_insert_with(|| isbn.to_owned());
        return;
    }
    if scheme.eq_ignore_ascii_case("calibre") || book.identifiers.len() >= MAX_PEOPLE {
        return;
    }
    let shown = if !scheme.is_empty() && !lower.contains(&scheme.to_ascii_lowercase()) { format!("{scheme}: {value}") } else { value.to_owned() };
    book.identifiers.push(shown);
}

fn drm<R: Read + Seek>(zip: &mut Zipped<R>) -> Option<&'static str> {
    if zip.has("META-INF/license.lcpl") {
        return Some("Readium LCP");
    }
    if zip.has("META-INF/sinf.xml") {
        return Some("Apple FairPlay");
    }
    if zip.has("META-INF/rights.xml") {
        let adobe = zip.read("META-INF/rights.xml", 1 << 20).is_some_and(|b| String::from_utf8_lossy(&b).to_ascii_lowercase().contains("adept"));
        return Some(if adobe { "Adobe ADEPT" } else { "Encrypted" });
    }
    let encryption = zip.xml("META-INF/encryption.xml")?;
    let mut data = Vec::new();
    encryption.find_all("EncryptedData", &mut data);
    let content = data.iter().any(|d| {
        let method = d.find("EncryptionMethod").and_then(|m| m.attr("Algorithm")).unwrap_or("").trim().to_ascii_lowercase();
        let uri = d.find("CipherReference").and_then(|c| c.attr("URI")).unwrap_or("").to_ascii_lowercase();
        let obfuscation = method == "http://www.idpf.org/2008/embedding" || method == "http://ns.adobe.com/pdf/enc#rc";
        let font = [".otf", ".ttf", ".woff", ".woff2", ".odttf"].iter().any(|x| uri.ends_with(x));
        !obfuscation && !font
    });
    content.then_some("Encrypted")
}

fn by_id<'a>(manifest: &'a [Item], id: &str) -> Option<&'a Item> {
    manifest.iter().find(|i| i.id == id)
}

fn is_image(item: &Item) -> bool {
    item.media.starts_with("image/") || [".jpg", ".jpeg", ".png", ".gif"].iter().any(|x| item.href.to_ascii_lowercase().ends_with(x))
}

fn first_image_href(e: &Element) -> Option<&str> {
    e.elements().find_map(|c| {
        let own = if c.is("img") {
            c.attr("src")
        } else if c.is("image") {
            c.attr("href")
        } else {
            None
        };
        own.filter(|h| !h.trim().is_empty()).or_else(|| first_image_href(c))
    })
}

fn image_in_page<R: Read + Seek>(zip: &mut Zipped<R>, page: &str) -> Option<Cover> {
    if let Some(cover) = zip.picture(page) {
        return Some(cover);
    }
    let xhtml = zip.xml(page)?;
    let href = resolve(page, first_image_href(&xhtml)?)?;
    zip.picture(&href)
}

fn cover<R: Read + Seek>(zip: &mut Zipped<R>, opf: &Element, opf_path: &str, manifest: &[Item], meta: Option<&str>) -> Option<Cover> {
    for item in manifest.iter().filter(|i| i.properties.split_whitespace().any(|p| p == "cover-image")) {
        if let Some(c) = zip.picture(&item.href) {
            return Some(c);
        }
    }
    if let Some(meta) = meta {
        let href = by_id(manifest, meta).map(|i| i.href.clone()).or_else(|| resolve(opf_path, meta));
        if let Some(c) = href.and_then(|h| image_in_page(zip, &h)) {
            return Some(c);
        }
    }
    if let Some(guide) = opf.child("guide").or_else(|| opf.find("guide")) {
        let refs: Vec<String> = guide
            .elements()
            .filter(|r| r.is("reference") && r.attr("type").is_some_and(|t| matches!(t.trim().to_ascii_lowercase().as_str(), "cover" | "other.ms-coverimage-standard" | "other.ms-coverimage" | "coverimagestandard")))
            .filter_map(|r| resolve(opf_path, r.attr("href")?))
            .collect();
        for href in refs {
            if let Some(c) = image_in_page(zip, &href) {
                return Some(c);
            }
        }
    }
    for item in manifest.iter().filter(|i| is_image(i) && (i.id.to_ascii_lowercase().contains("cover") || i.href.to_ascii_lowercase().contains("cover"))) {
        if let Some(c) = zip.picture(&item.href) {
            return Some(c);
        }
    }
    let spine = opf.child("spine").or_else(|| opf.find("spine"))?;
    let first = spine.elements().filter(|e| e.is("itemref")).find_map(|e| by_id(manifest, e.attr("idref")?.trim()))?;
    let href = first.href.clone();
    image_in_page(zip, &href)
}

#[cfg(test)]
#[path = "../../test/epub.rs"]
mod tests;

const BODY_BYTES: usize = 60 * 1024;
const MAX_DEPTH: u8 = 8;

pub(crate) fn text(file: &mut File) -> Option<BookText> {
    text_from(&mut Zipped::open(BufReader::new(file))?)
}

fn text_from<R: Read + Seek>(zip: &mut Zipped<R>) -> Option<BookText> {
    let opf_path = package_path(zip)?;
    let opf = zip.xml(&opf_path)?;
    if !opf.is("package") {
        return None;
    }
    let manifest = manifest(&opf, &opf_path);
    let book = opf.child("metadata").or_else(|| opf.find("metadata")).map(metadata).unwrap_or_default();
    let title = book.titles.iter().find(|(_, kind)| kind.as_deref() == Some("main")).or_else(|| book.titles.first()).map(|(t, _)| tidy(t)).unwrap_or_default();
    let spine = opf.child("spine").or_else(|| opf.find("spine"));
    let contents = nav_contents(zip, &manifest).or_else(|| ncx_contents(zip, &manifest, spine)).unwrap_or_default();
    let chapters: Vec<&Item> = spine
        .map(|s| s.elements().filter(|e| e.is("itemref") && !e.attr("linear").is_some_and(|l| l.trim().eq_ignore_ascii_case("no"))).filter_map(|e| by_id(&manifest, e.attr("idref")?.trim())).collect())
        .unwrap_or_default();
    let mut body = String::new();
    let mut truncated = false;
    if drm(zip).is_none() {
        for item in chapters.iter().filter(|i| !i.properties.split_whitespace().any(|p| p == "nav") && (i.media.is_empty() || i.media.contains("html"))) {
            if body.len() >= BODY_BYTES {
                truncated = true;
                break;
            }
            let Some(bytes) = zip.read(&item.href, MAX_TEXT_BYTES as u64) else { continue };
            body.push_str(chapter_body(&decode_document(&bytes)));
        }
    }
    if body.len() > BODY_BYTES {
        let mut end = BODY_BYTES;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body.truncate(end);
        truncated = true;
    }
    Some(BookText { title, authors: join(&book.authors), contents, body, truncated })
}

fn chapter_body(page: &str) -> &str {
    let lower = page.to_ascii_lowercase();
    let start = lower.find("<body").and_then(|i| lower[i..].find('>').map(|j| i + j + 1)).unwrap_or(0);
    let end = lower.rfind("</body>").filter(|&e| e >= start).unwrap_or(page.len());
    &page[start..end]
}

fn nav_contents<R: Read + Seek>(zip: &mut Zipped<R>, manifest: &[Item]) -> Option<Vec<(u8, String)>> {
    let nav = manifest.iter().find(|i| i.properties.split_whitespace().any(|p| p == "nav"))?;
    let xml = zip.xml(&nav.href)?;
    let mut navs = Vec::new();
    xml.find_all("nav", &mut navs);
    let toc = navs.iter().find(|n| n.attr("type").is_some_and(|t| t.split_whitespace().any(|w| w == "toc"))).or(navs.first())?;
    let mut out = Vec::new();
    nav_list(toc.find("ol")?, 0, &mut out);
    (!out.is_empty()).then_some(out)
}

fn nav_list(list: &Element, depth: u8, out: &mut Vec<(u8, String)>) {
    for item in list.elements().filter(|e| e.is("li")) {
        if out.len() >= MAX_CONTENTS {
            return;
        }
        let label = item.elements().find(|e| e.is("a") || e.is("span")).map(|e| tidy(&e.text())).filter(|l| !l.is_empty());
        if let Some(label) = label {
            out.push((depth, label));
        }
        if let Some(nested) = item.child("ol").filter(|_| depth < MAX_DEPTH) {
            nav_list(nested, depth + 1, out);
        }
    }
}

fn ncx_contents<R: Read + Seek>(zip: &mut Zipped<R>, manifest: &[Item], spine: Option<&Element>) -> Option<Vec<(u8, String)>> {
    let by_spine = spine.and_then(|s| s.attr("toc")).and_then(|id| by_id(manifest, id.trim()));
    let item = by_spine.or_else(|| manifest.iter().find(|i| i.media == "application/x-dtbncx+xml"))?;
    let xml = zip.xml(&item.href)?;
    let mut out = Vec::new();
    nav_points(xml.find("navMap")?, 0, &mut out);
    (!out.is_empty()).then_some(out)
}

fn nav_points(parent: &Element, depth: u8, out: &mut Vec<(u8, String)>) {
    for point in parent.elements().filter(|e| e.is("navPoint")) {
        if out.len() >= MAX_CONTENTS {
            return;
        }
        let label = point.path(&["navLabel", "text"]).map(|t| tidy(&t.text())).filter(|l| !l.is_empty());
        if let Some(label) = label {
            out.push((depth, label));
        }
        if depth < MAX_DEPTH {
            nav_points(point, depth + 1, out);
        }
    }
}
