use super::zipped::{core_properties, date, related, series, Element, Zipped};
use crate::{Field, Found, Section};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

const MAX_PEOPLE: usize = 64;

pub(super) fn read(file: &mut File, _path: &Path) -> Option<Found> {
    let mut zip = Zipped::open(BufReader::new(file))?;
    read_from(&mut zip)
}

pub(super) fn read_from<R: Read + Seek>(zip: &mut Zipped<R>) -> Option<Found> {
    let rels = zip.relationships("");
    let book = related(&rels, "/relationships/book").map(str::to_owned);
    let core = related(&rels, "metadata/core-properties").map(str::to_owned);
    if book.is_none() && core.is_none() {
        return None;
    }
    let mut found = Found::default();
    let description = book.as_deref().and_then(|b| zip.xml(b)).filter(|d| d.is("fb3-description"));
    if let Some(d) = &description {
        fill(d, &mut found);
    }
    let has_title = found.groups.iter().flat_map(|g| &g.rows).any(|(l, _)| *l == crate::Label::Field(Field::Title));
    if !has_title {
        if let Some(core) = core.as_deref().and_then(|c| zip.xml(c)) {
            core_properties(&core, &mut found, false);
        }
    }
    found.field(Section::Book, Field::Format, "FB3");
    let mut targets: Vec<String> = Vec::new();
    targets.extend(related(&rels, "/relationships/cover").map(str::to_owned));
    if let Some(b) = &book {
        targets.extend(related(&zip.relationships(b), "/relationships/cover").map(str::to_owned));
    }
    targets.extend(related(&rels, "metadata/thumbnail").map(str::to_owned));
    found.cover = targets.iter().find_map(|t| zip.picture(t));
    Some(found)
}

fn main_title(e: &Element) -> Option<String> {
    let t = e.child("title").map(|t| t.child("main").unwrap_or(t).text()).unwrap_or_default();
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn name_of(subject: &Element) -> String {
    let parts: Vec<String> = ["first-name", "middle-name", "last-name"].iter().filter_map(|n| subject.child(n)).map(|c| c.text().trim().to_owned()).filter(|t| !t.is_empty()).collect();
    if parts.is_empty() {
        main_title(subject).unwrap_or_default()
    } else {
        parts.join(" ")
    }
}

fn push(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.contains(&value) && list.len() < MAX_PEOPLE {
        list.push(value);
    }
}

fn fill(d: &Element, found: &mut Found) {
    let put = |found: &mut Found, field: Field, value: &str| found.field(Section::Book, field, value);
    if let Some(t) = main_title(d) {
        put(found, Field::Title, &t);
    }
    let (mut authors, mut translators, mut illustrators, mut publishers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    if let Some(relations) = d.child("fb3-relations") {
        for s in relations.elements().filter(|e| e.is("subject")) {
            let list = match s.attr("link").map(|l| l.trim().to_ascii_lowercase()).as_deref() {
                Some("author" | "co-author") => &mut authors,
                Some("translator") => &mut translators,
                Some("illustrator" | "painter" | "artist") => &mut illustrators,
                Some("publisher") => &mut publishers,
                _ => continue,
            };
            push(list, name_of(s));
        }
    }
    put(found, Field::Authors, &authors.join(", "));
    put(found, Field::Translators, &translators.join(", "));
    put(found, Field::Illustrators, &illustrators.join(", "));
    let periodical = d.child("periodical");
    let issue = periodical.and_then(|p| p.child("issue")).and_then(|i| i.attr("number"));
    let sequence = d.child("sequence").and_then(|s| Some(series(&main_title(s)?, s.attr("number"))));
    if let Some(s) = sequence.or_else(|| periodical.and_then(|p| Some(series(&main_title(p)?, issue)))) {
        put(found, Field::Series, &s);
    }
    let paper = d.child("paper-publish-info");
    let attr_or_child = |e: Option<&Element>, name: &str| -> Option<String> {
        let e = e?;
        e.attr(name).map(str::to_owned).or_else(|| e.child(name).map(Element::text)).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
    };
    if let Some(p) = attr_or_child(paper, "publisher") {
        push(&mut publishers, p);
    }
    put(found, Field::Publisher, &publishers.join(", "));
    let written = d.child("written").and_then(|w| w.child("date")).and_then(|dt| dt.attr("value").map(str::to_owned).or_else(|| Some(dt.text())));
    if let Some(v) = attr_or_child(paper, "year").or(written) {
        put(found, Field::Published, &date(&v));
    }
    if let Some(updated) = d.child("document-info").and_then(|i| i.attr("updated")) {
        put(found, Field::Modified, &date(updated));
    }
    if let Some(lang) = d.child("lang") {
        put(found, Field::Language, &lang.text());
    }
    let mut genres = Vec::new();
    if let Some(c) = d.child("fb3-classification") {
        for s in c.elements().filter(|e| e.is("subject")) {
            push(&mut genres, s.text().trim().to_owned());
        }
    }
    put(found, Field::Genre, &genres.join(", "));
    if let Some(isbn) = attr_or_child(paper, "isbn").or_else(|| attr_or_child(periodical, "issn")) {
        put(found, Field::Isbn, &isbn);
    }
    if let Some(a) = d.child("annotation") {
        put(found, Field::Description, &a.text());
    }
    if let Some(p) = d.child("document-info").and_then(|i| i.attr("program-used")) {
        put(found, Field::Producer, p);
    }
}

#[cfg(test)]
#[path = "../../test/fb3.rs"]
mod tests;
