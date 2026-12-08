use super::zipped::{self, core_properties, related, resolve, Element, Zipped};
use crate::{Cover, Field, Found, Label, Section, MAX_TEXT_BYTES};
use quick_xml::events::Event;
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

const MAX_DOCUMENTS: usize = 256;
const MAX_EVENTS: usize = 4_000_000;
const MAX_BRUSHES: usize = 64;
const MAX_SIDE: f64 = 1_000_000.0;
const COVER_SHARE: f64 = 0.4;
const MM_PER_UNIT: f64 = 25.4 / 96.0;
const PAPERS: &[(&str, f64, f64)] = &[("A4", 210.0, 297.0), ("Letter", 215.9, 279.4), ("Legal", 215.9, 355.6), ("A5", 148.0, 210.0)];

pub(super) fn read(file: &mut File, path: &Path) -> Option<Found> {
    let open = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("oxps"));
    let mut zip = Zipped::open(BufReader::new(file))?;
    read_from(&mut zip, open)
}

pub(super) fn read_from<R: Read + Seek>(zip: &mut Zipped<R>, open_ext: bool) -> Option<Found> {
    let rels = zip.relationships("");
    let fixed = rels.iter().find(|r| r.kind.to_ascii_lowercase().ends_with("/fixedrepresentation")).map(|r| (r.kind.to_ascii_lowercase(), r.target.clone()));
    let core = related(&rels, "metadata/core-properties").map(str::to_owned);
    let thumbnail = related(&rels, "metadata/thumbnail").map(str::to_owned);
    let (kind, sequence) = fixed?;
    let mut found = Found::default();
    if let Some(core) = core.as_deref().and_then(|c| zip.xml(c)) {
        core_properties(&core, &mut found, false);
    }
    let (pages, first) = pages(zip, &sequence);
    let page = first.as_deref().and_then(|p| Some((p, zip.xml(p)?))).filter(|(_, e)| e.is("FixedPage"));
    let size = page.as_ref().and_then(|(_, e)| page_size(e));
    if let Some((_, e)) = &page {
        let has_language = found.groups.iter().flat_map(|g| &g.rows).any(|(l, _)| *l == Label::Field(Field::Language));
        if let Some(lang) = e.attr("lang").filter(|_| !has_language) {
            found.field(Section::Book, Field::Language, lang);
        }
    }
    if pages > 0 {
        found.field(Section::Book, Field::Pages, pages.to_string());
    }
    if let Some((w, h)) = size {
        found.field(Section::Book, Field::PageSize, paper(w * MM_PER_UNIT, h * MM_PER_UNIT));
    }
    let open = kind.contains("openxps") || (open_ext && !kind.contains("microsoft.com"));
    found.field(Section::Book, Field::Format, if open { "OpenXPS" } else { "XPS" });
    found.cover = thumbnail.and_then(|t| zip.picture(&t));
    if found.cover.is_none() {
        if let (Some((part, e)), Some(size)) = (&page, size) {
            found.cover = page_image(zip, part, e, size);
        }
    }
    Some(found)
}

fn positive(n: f64) -> Option<f64> {
    (n.is_finite() && n > 0.0 && n < MAX_SIDE).then_some(n)
}

fn length(v: Option<&str>) -> Option<f64> {
    positive(v?.trim().parse::<f64>().ok()?)
}

fn page_size(page: &Element) -> Option<(f64, f64)> {
    Some((length(page.attr("Width"))?, length(page.attr("Height"))?))
}

fn paper(w: f64, h: f64) -> String {
    let named = PAPERS.iter().find(|(_, pw, ph)| ((w - pw).abs() <= 1.0 && (h - ph).abs() <= 1.0) || ((w - ph).abs() <= 1.0 && (h - pw).abs() <= 1.0));
    let mm = |v: f64| {
        let r = (v * 10.0).round() / 10.0;
        if r.fract() == 0.0 {
            format!("{r:.0}")
        } else {
            format!("{r:.1}")
        }
    };
    match named {
        Some((name, ..)) => format!("{name} ({} × {} mm)", mm(w), mm(h)),
        None => format!("{} × {} mm", mm(w), mm(h)),
    }
}

fn viewport_area(brush: &Element) -> Option<f64> {
    let parts: Vec<f64> = brush.attr("Viewport")?.split([',', ' ']).filter(|s| !s.is_empty()).map(|s| s.trim().parse::<f64>().ok()).collect::<Option<_>>()?;
    let [_, _, w, h] = parts.as_slice() else { return None };
    let (w, h) = (positive(*w)?, positive(*h)?);
    Some(w * h)
}

fn page_image<R: Read + Seek>(zip: &mut Zipped<R>, part: &str, page: &Element, (w, h): (f64, f64)) -> Option<Cover> {
    let mut brushes = Vec::new();
    page.find_all("ImageBrush", &mut brushes);
    let mut candidates: Vec<(f64, String)> = brushes
        .iter()
        .take(MAX_BRUSHES)
        .filter_map(|b| {
            let source = b.attr("ImageSource")?.trim();
            if source.starts_with('{') {
                return None;
            }
            let target = resolve(part, source)?;
            let lower = target.to_ascii_lowercase();
            if [".tif", ".tiff", ".wdp", ".jxr", ".hdp"].iter().any(|x| lower.ends_with(x)) {
                return None;
            }
            let area = viewport_area(b)?;
            (area >= w * h * COVER_SHARE).then_some((area, target))
        })
        .collect();
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
    candidates.dedup_by(|a, b| a.1 == b.1);
    candidates.into_iter().find_map(|(_, target)| zip.picture(&target))
}

fn sources(bytes: &[u8], element: &str, mut each: impl FnMut(Option<String>) -> bool) {
    let mut reader = zipped::reader(bytes);
    let mut buf = Vec::new();
    for _ in 0..MAX_EVENTS {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref().eq_ignore_ascii_case(element.as_bytes()) => {
                let source = e.attributes().with_checks(false).flatten().find(|a| a.key.local_name().as_ref().eq_ignore_ascii_case(b"Source")).map(|a| zipped::unescape(&String::from_utf8_lossy(&a.value)));
                if !each(source) {
                    return;
                }
            }
            Ok(Event::Eof) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

fn pages<R: Read + Seek>(zip: &mut Zipped<R>, sequence: &str) -> (usize, Option<String>) {
    let Some(seq) = zip.read(sequence, MAX_TEXT_BYTES as u64) else { return (0, None) };
    let mut documents = Vec::new();
    sources(&seq, "DocumentReference", |s| {
        if let Some(doc) = s.and_then(|s| resolve(sequence, &s)) {
            documents.push(doc);
        }
        documents.len() < MAX_DOCUMENTS
    });
    let mut total = 0usize;
    let mut first = None;
    for doc in documents {
        let Some(bytes) = zip.read(&doc, MAX_TEXT_BYTES as u64) else { continue };
        sources(&bytes, "PageContent", |s| {
            if first.is_none() {
                first = s.and_then(|s| resolve(&doc, &s));
            }
            total = total.saturating_add(1);
            true
        });
    }
    (total, first)
}

#[cfg(test)]
#[path = "../../test/xps.rs"]
mod tests;
