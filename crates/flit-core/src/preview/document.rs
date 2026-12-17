use super::{html, Doc, TEXT_BYTES};
use crate::i18n::{P, S};
use serde::{Deserialize, Serialize};

pub const HEADER: &[u8] = b"FLIT-DOCUMENT\0";
pub const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";
pub const MAX_CONTENTS: usize = 400;
pub const MAX_TABLES: usize = 64;
pub const MAX_COLUMNS: usize = 24;
pub const MAX_ROWS: usize = 60;
pub const MAX_CELL_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Extract {
    Book(Book),
    Database(Database),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    pub title: String,
    pub authors: String,
    pub contents: Vec<(u8, String)>,
    pub body: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Database {
    pub tables: Vec<DbTable>,
    pub views: Vec<String>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DbTable {
    pub name: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total: u64,
    pub more: bool,
}

pub fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() && c != '\n' && c != '\t' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
}

pub fn clip(text: &str, chars: usize) -> String {
    let mut out: String = text.chars().take(chars).map(|c| if c.is_control() { ' ' } else { c }).collect();
    if text.chars().nth(chars).is_some() {
        out.push('…');
    }
    out
}

pub(super) fn html_doc(html: &str, truncated: bool, current: impl Fn() -> bool) -> Option<Doc> {
    let fits = html.len() <= TEXT_BYTES;
    let mut doc = html::build(html.as_bytes(), false, current)?;
    doc.html = None;
    doc.truncated |= truncated || !fits;
    Some(doc)
}

pub(super) const HEAD: &str = "<meta charset=\"utf-8\">";

impl Extract {
    pub fn into_doc(self, current: impl Fn() -> bool) -> Option<Doc> {
        match self {
            Extract::Book(book) => book_doc(&book, current),
            Extract::Database(db) => database_doc(&db, current),
        }
    }
}

fn book_doc(book: &Book, current: impl Fn() -> bool) -> Option<Doc> {
    let mut out = String::from(HEAD);
    if !book.title.trim().is_empty() {
        out.push_str("<h1>");
        escape(&mut out, book.title.trim());
        out.push_str("</h1>");
    }
    if !book.authors.trim().is_empty() {
        out.push_str("<p><i>");
        escape(&mut out, book.authors.trim());
        out.push_str("</i></p>");
    }
    if !book.contents.is_empty() {
        out.push_str("<h2>");
        escape(&mut out, S::PreviewDocumentContents.t());
        out.push_str("</h2>");
        let mut depth = 0u8;
        for (level, title) in book.contents.iter().take(MAX_CONTENTS) {
            let level = (*level).min(6) + 1;
            while depth < level {
                out.push_str("<ul>");
                depth += 1;
            }
            while depth > level {
                out.push_str("</ul>");
                depth -= 1;
            }
            out.push_str("<li>");
            escape(&mut out, &clip(title.trim(), MAX_CELL_CHARS));
            out.push_str("</li>");
        }
        for _ in 0..depth {
            out.push_str("</ul>");
        }
        out.push_str("<hr>");
    }
    let room = TEXT_BYTES.saturating_sub(out.len());
    let cut = book.body.len() > room;
    let mut end = book.body.len().min(room);
    while !book.body.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&book.body[..end]);
    html_doc(&out, book.truncated || cut, current)
}

fn database_doc(db: &Database, current: impl Fn() -> bool) -> Option<Doc> {
    let mut out = String::from(HEAD);
    let mut cut = db.truncated;
    for table in &db.tables {
        let mut part = String::new();
        part.push_str("<h2>");
        escape(&mut part, &table.name);
        part.push_str("</h2><p>");
        let shown = table.rows.len() as u64;
        let total = format!("{}{}", crate::i18n::num(table.total), if table.more { "+" } else { "" });
        let count = if shown < table.total || table.more { crate::trn!(P::PreviewDocumentFirstRows, shown, total = total) } else { crate::trn!(P::PreviewDocumentRows, table.total) };
        escape(&mut part, &count);
        part.push_str("</p>");
        if !table.columns.is_empty() {
            part.push_str("<table><tr>");
            for column in &table.columns {
                part.push_str("<th>");
                escape(&mut part, &clip(column, MAX_CELL_CHARS));
                part.push_str("</th>");
            }
            part.push_str("</tr>");
            for row in &table.rows {
                part.push_str("<tr>");
                for cell in row {
                    part.push_str("<td>");
                    escape(&mut part, &clip(cell, MAX_CELL_CHARS));
                    part.push_str("</td>");
                }
                part.push_str("</tr>");
            }
            part.push_str("</table>");
        }
        if out.len() + part.len() > TEXT_BYTES {
            cut = true;
            break;
        }
        out.push_str(&part);
    }
    if !db.views.is_empty() {
        let mut part = String::from("<h2>");
        escape(&mut part, S::PreviewDocumentViews.t());
        part.push_str("</h2><ul>");
        for view in &db.views {
            part.push_str("<li>");
            escape(&mut part, &clip(view, MAX_CELL_CHARS));
            part.push_str("</li>");
        }
        part.push_str("</ul>");
        if out.len() + part.len() <= TEXT_BYTES {
            out.push_str(&part);
        } else {
            cut = true;
        }
    }
    html_doc(&out, cut, current)
}

#[cfg(test)]
#[path = "../../test/preview/document.rs"]
mod tests;
