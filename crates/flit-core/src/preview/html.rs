use super::{decode, expand_tabs, limit_chars, syntax, text_doc, Alignment, Block, Doc, Table, Tone, TEXT_BYTES, TEXT_CHARS};
use crate::i18n::S;
use encoding_rs::Encoding;
use quick_xml::escape::resolve_html5_entity;
use smallvec::SmallVec;
use std::borrow::Cow;
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub title: String,
    pub lang: String,
    pub links: usize,
    pub images: usize,
    pub scripts: usize,
    pub tables: usize,
    pub forms: usize,
}

fn entities(text: &str) -> Cow<'_, str> {
    let Some((before, rest)) = text.split_once('&') else { return Cow::Borrowed(text) };
    let mut result = String::with_capacity(text.len());
    result.push_str(before);
    for part in rest.split('&') {
        if let Some((name, tail)) = part.split_once(';') {
            if let Some(number) = name.strip_prefix('#') {
                let value = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                if let Ok(code) = value {
                    result.push(char::from_u32(code).filter(|&ch| ch != '\0').unwrap_or(char::REPLACEMENT_CHARACTER));
                    result.push_str(tail);
                    continue;
                }
            } else if let Some(replacement) = resolve_html5_entity(name) {
                result.push_str(replacement);
                result.push_str(tail);
                continue;
            }
        }
        result.push('&');
        result.push_str(part);
    }
    Cow::Owned(result)
}

struct Tag<'a> {
    name: Cow<'a, str>,
    attrs: SmallVec<[(&'a str, &'a str); 1]>,
    empty: bool,
    raw: &'a str,
}

impl<'a> Tag<'a> {
    fn attr(&self, name: &str) -> Option<&'a str> {
        self.attrs.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| *value)
    }

    fn charset(&self) -> Option<&'static Encoding> {
        let label = self.attr("charset").or_else(|| {
            self.attr("content")?.split(';').find_map(|part| {
                let (key, value) = part.split_once('=')?;
                key.trim().eq_ignore_ascii_case("charset").then(|| value.trim().trim_matches(['\'', '"']))
            })
        })?;
        Encoding::for_label(label.as_bytes()).map(Encoding::output_encoding)
    }
}

enum Token<'a> {
    Open(Tag<'a>),
    Close(Cow<'a, str>),
    Text(Cow<'a, str>),
}

struct Tokens<'a>(&'a str);

impl<'a> Tokens<'a> {
    fn until(&mut self, end: &str) -> &'a str {
        let (part, rest) = self.0.split_once(end).unwrap_or((self.0, ""));
        self.0 = rest;
        part
    }

    fn raw(&mut self, name: &str) -> &'a str {
        let input = self.0;
        for (at, _) in input.match_indices("</") {
            let tag = input[at + 2..].split(['>', '/', ' ', '\t', '\n', '\r', '<']).next().unwrap_or_default();
            if name.eq_ignore_ascii_case(tag) {
                self.0 = &input[at + 2 + tag.len()..];
                self.until(">");
                return &input[..at];
            }
            if name == "title" && tag.eq_ignore_ascii_case("head") {
                self.0 = &input[at..];
                return &input[..at];
            }
        }
        self.0 = "";
        input
    }

    fn prefix(&mut self, stop: impl Fn(char) -> bool) -> &'a str {
        let (part, rest) = self.0.split_at(self.0.find(stop).unwrap_or(self.0.len()));
        self.0 = rest;
        part
    }

    fn tag(&mut self, closing: bool) -> Token<'a> {
        let name = self.prefix(|c| c.is_ascii_whitespace() || matches!(c, '/' | '>' | '<'));
        let name = if name.as_bytes().iter().any(u8::is_ascii_uppercase) { Cow::Owned(name.to_ascii_lowercase()) } else { Cow::Borrowed(name) };
        if closing {
            self.until(">");
            return Token::Close(name);
        }
        let mut attrs = SmallVec::new();
        let mut empty = matches!(name.as_ref(), "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "param" | "source" | "track" | "wbr");
        loop {
            self.0 = self.0.trim_ascii_start();
            if let Some(rest) = self.0.strip_prefix("/>") {
                self.0 = rest;
                empty = true;
                break;
            }
            if let Some(rest) = self.0.strip_prefix('>') {
                self.0 = rest;
                break;
            }
            if self.0.is_empty() || self.0.starts_with('<') {
                break;
            }
            let key = self.prefix(|c| c.is_ascii_whitespace() || matches!(c, '=' | '/' | '>' | '<'));
            if key.is_empty() {
                self.0 = &self.0[1..];
                continue;
            }
            self.0 = self.0.trim_ascii_start();
            let value = if let Some(after) = self.0.strip_prefix('=') {
                self.0 = after.trim_ascii_start();
                if let Some(quote @ ('\'' | '"')) = self.0.chars().next() {
                    self.0 = &self.0[1..];
                    self.until(if quote == '\'' { "'" } else { "\"" })
                } else {
                    self.prefix(|c| c.is_ascii_whitespace() || matches!(c, '>' | '<'))
                }
            } else {
                ""
            };
            attrs.push((key, value));
        }
        let raw = if !empty && matches!(name.as_ref(), "title" | "script" | "style" | "iframe") {
            empty = true;
            self.raw(&name)
        } else {
            ""
        };
        Token::Open(Tag { name, attrs, empty, raw })
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.0.is_empty() {
            let Some(after) = self.0.strip_prefix('<') else { return Some(Token::Text(entities(self.prefix(|c| c == '<')))) };
            self.0 = after;
            if let Some(rest) = after.strip_prefix("!--") {
                self.0 = rest;
                self.until("-->");
            } else if let Some(rest) = after.strip_prefix("![CDATA[") {
                self.0 = rest;
                return Some(Token::Text(Cow::Borrowed(self.until("]]>"))));
            } else if after.starts_with(['!', '?']) {
                self.until(">");
            } else {
                let opening = after.strip_prefix('/').unwrap_or(after);
                if !opening.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                    return Some(Token::Text(Cow::Borrowed("<")));
                }
                self.0 = opening;
                return Some(self.tag(opening.len() != after.len()));
            }
        }
        None
    }
}

fn decoded(bytes: &[u8]) -> (Cow<'_, str>, &'static str) {
    if Encoding::for_bom(bytes).is_none() {
        let prefix = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
        for token in Tokens(&prefix) {
            if let Token::Open(tag) = token {
                if tag.name == "body" {
                    break;
                }
                if tag.name == "meta" {
                    if let Some(enc) = tag.charset() {
                        return (enc.decode_without_bom_handling(bytes).0, enc.name());
                    }
                }
            }
        }
    }
    decode(bytes)
}

#[derive(Clone, Copy, Default)]
struct Style {
    block: Option<Block>,
    paragraph: bool,
    quotes: u8,
    bold: bool,
    code: bool,
    strike: bool,
}

struct Element<'a> {
    name: Cow<'a, str>,
    previous: Style,
}

struct Grid {
    table: Table,
    cell: Option<(u32, usize)>,
    split: bool,
}

impl Grid {
    fn start(&mut self, doc: &Doc, tag: &Tag<'_>) {
        if self.table.rows.is_empty() {
            self.table.rows.push(Vec::new());
        }
        let width = tag.attr("colspan").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).clamp(1, 24);
        self.cell = Some((doc.runs.len() as u32, width));
        self.split = false;
    }

    fn finish(&mut self, doc: &Doc) {
        self.split = false;
        let (Some((start, width)), Some(row)) = (self.cell.take(), self.table.rows.last_mut()) else { return };
        let end = doc.runs.len() as u32;
        if row.len() == 24 {
            row[23].end = end;
        } else {
            row.push(start..end);
            row.resize((row.len() + width - 1).min(24), end..end);
            self.table.align.resize(self.table.align.len().max(row.len()), Alignment::Left);
        }
    }
}

fn block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "aside"
            | "nav"
            | "address"
            | "figure"
            | "figcaption"
            | "details"
            | "summary"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "hr"
            | "table"
            | "tr"
            | "td"
            | "th"
    )
}

const LINEAR_DEPTH: usize = 64;

#[derive(Default)]
struct Reader<'a> {
    doc: Doc,
    summary: Summary,
    style: Style,
    stack: Vec<Element<'a>>,
    deep_tags: HashMap<String, SmallVec<[usize; 1]>>,
    indexed: usize,
    lists: Vec<Option<i64>>,
    grid: Option<Grid>,
    link: Option<(u32, String)>,
    pending_space: bool,
    marker: Option<String>,
    in_head: bool,
    hidden: Option<(Cow<'a, str>, usize)>,
    content: String,
    used: usize,
}

impl<'a> Reader<'a> {
    fn write(&mut self, text: &str, tone: Tone) {
        let text = if let Some((at, _)) = text.char_indices().nth(TEXT_CHARS - self.used) {
            self.doc.truncated = true;
            &text[..at]
        } else {
            text
        };
        self.used += text.chars().count();
        self.doc.styled_run(text, tone, self.style.bold, self.style.code || self.style.block == Some(Block::Code), self.style.strike);
    }

    fn space(&mut self) {
        if self.grid.as_mut().is_some_and(|g| std::mem::take(&mut g.split)) {
            self.pending_space = false;
            if !self.doc.text.ends_with('\n') {
                self.write("\n", Tone::Plain);
            }
        }
        if std::mem::take(&mut self.pending_space) && self.used < TEXT_CHARS && self.doc.open_start() < self.doc.runs.len() as u32 && !self.doc.text.ends_with(['\t', '\n', ' ']) {
            self.doc.run(" ", Tone::Plain, false, false);
            self.used += 1;
        }
    }

    fn text(&mut self, text: &str, tone: Tone) {
        if self.in_head || self.hidden.is_some() || self.grid.as_ref().is_some_and(|g| g.cell.is_none()) {
            return;
        }
        let mut content = std::mem::take(&mut self.content);
        content.clear();
        if self.style.block == Some(Block::Code) {
            self.space();
            expand_tabs(text, &mut content);
        } else {
            for ch in text.chars() {
                if ch.is_ascii_whitespace() {
                    self.pending_space = true;
                } else {
                    if content.is_empty() {
                        self.space();
                    } else if std::mem::take(&mut self.pending_space) {
                        content.push(' ');
                    }
                    content.push(ch);
                }
            }
        }
        if content.is_empty() {
            self.content = content;
            return;
        }
        if let Some(marker) = self.marker.take() {
            self.write(&marker, Tone::Dim);
        }
        let tone = if self.link.is_some() {
            Tone::Link
        } else if self.style.code {
            Tone::String
        } else {
            tone
        };
        self.write(&content, tone);
        self.content = content;
    }

    fn paragraph(&mut self) {
        self.pending_space = false;
        let end = self.doc.runs.len() as u32;
        if let Some(grid) = &mut self.grid {
            grid.split |= grid.cell.is_some_and(|(start, _)| start < end);
        } else if self.doc.open_start() < end {
            let block = self.style.block.unwrap_or(if self.style.quotes > 0 { Block::Quote } else { Block::Body });
            self.doc.para_with_quote_depth(block, self.style.quotes);
        }
    }

    fn pop(&mut self) {
        let Some(element) = self.stack.pop() else { return };
        let name = element.name.as_ref();
        if self.stack.len() < self.indexed {
            self.indexed = self.stack.len();
            if let Some(positions) = self.deep_tags.get_mut(name) {
                positions.pop();
                if positions.is_empty() {
                    self.deep_tags.remove(name);
                }
            }
        }
        if block(name) {
            self.paragraph();
        }
        match name {
            "a" => {
                if let Some((start, href)) = self.link.take() {
                    let end = self.doc.text.len() as u32;
                    if start < end {
                        self.doc.links.push((start..end, href));
                    }
                }
            }
            "ul" | "ol" => {
                self.lists.pop();
            }
            "li" => self.marker = None,
            "th" | "td" => {
                if let Some(grid) = &mut self.grid {
                    grid.finish(&self.doc);
                }
            }
            "table" => {
                if let Some(grid) = self.grid.take() {
                    if !grid.table.align.is_empty() {
                        let index = self.doc.tables.len();
                        self.doc.tables.push(grid.table);
                        self.doc.para_with_quote_depth(Block::Table(index), self.style.quotes);
                    }
                }
            }
            _ => {}
        }
        self.style = element.previous;
    }

    fn deep_match(&mut self, tags: &[&str], boundary: &[&str]) -> Option<usize> {
        for i in self.indexed.max(LINEAR_DEPTH)..self.stack.len() {
            let name = self.stack[i].name.as_ref();
            if let Some(positions) = self.deep_tags.get_mut(name) {
                positions.push(i);
            } else {
                self.deep_tags.insert(name.to_owned(), SmallVec::from_buf([i]));
            }
        }
        self.indexed = self.stack.len();
        tags.iter().chain(boundary).filter_map(|&name| self.deep_tags.get(name)?.last().copied()).max()
    }

    fn close(&mut self, tags: &[&str], boundary: &[&str]) {
        let depth = self.stack.len().min(LINEAR_DEPTH);
        let deep = (depth < self.stack.len()).then(|| self.deep_match(tags, boundary)).flatten();
        let at = deep.or_else(|| self.stack[..depth].iter().rposition(|e| tags.contains(&e.name.as_ref()) || boundary.contains(&e.name.as_ref())));
        if let Some(index) = at.filter(|&i| tags.contains(&self.stack[i].name.as_ref())) {
            while self.stack.len() > index {
                self.pop();
            }
        }
    }

    fn end(&mut self, name: &str) {
        if let Some((hidden, depth)) = &mut self.hidden {
            if name == hidden.as_ref() {
                *depth -= 1;
                if *depth == 0 {
                    self.hidden = None;
                }
            }
        } else if name == "head" {
            self.in_head = false;
        } else {
            self.close(&[name], &[]);
        }
    }

    fn open(&mut self, tag: Tag<'a>) {
        let name = tag.name.as_ref();
        if name == "script" {
            self.summary.scripts += 1;
        }
        if let Some((hidden, depth)) = &mut self.hidden {
            if name == hidden.as_ref() && !tag.empty {
                *depth += 1;
            }
            return;
        }
        if tag.attr("hidden").is_some() || matches!(name, "script" | "style" | "noscript" | "template" | "svg" | "iframe" | "object") {
            if !tag.empty {
                self.hidden = Some((tag.name, 1));
            }
            return;
        }
        match name {
            "html" => {
                self.summary.lang = entities(tag.attr("lang").unwrap_or_default()).into_owned();
                limit_chars(&mut self.summary.lang, 64);
            }
            "title" => {
                self.summary.title = entities(tag.raw).split_whitespace().collect::<Vec<_>>().join(" ");
                if limit_chars(&mut self.summary.title, 511) {
                    self.summary.title.push('…');
                }
                return;
            }
            "head" => {
                self.in_head = !tag.empty;
                return;
            }
            "body" => self.in_head = false,
            _ if self.in_head => return,
            _ => {}
        }
        if block(name) {
            if self.style.paragraph {
                self.close(&["p", "h1", "h2", "h3", "h4", "h5", "h6"], &["table", "li", "td", "th"]);
            }
            self.paragraph();
        }
        match name {
            "li" => self.close(&["li"], &["ol", "ul"]),
            "dt" | "dd" => self.close(&["dt", "dd"], &["dl"]),
            "tr" | "tbody" | "thead" | "tfoot" => self.close(&["tr"], &["table"]),
            "td" | "th" => self.close(&["td", "th"], &["tr", "table"]),
            "a" if self.link.is_some() => self.close(&["a"], &[]),
            "table" if self.grid.is_some() => self.close(&["table"], &[]),
            _ => {}
        }
        let previous = self.style;
        match name {
            "p" => self.style.paragraph = true,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.style.paragraph = true;
                self.style.block = Some(Block::Heading(name.as_bytes()[1] - b'0'));
                self.style.bold = true;
            }
            "hr" if self.grid.is_none() => self.doc.para_with_quote_depth(Block::Rule, self.style.quotes),
            "br" => {
                self.pending_space = false;
                self.write("\n", Tone::Plain);
            }
            "blockquote" => self.style.quotes = self.style.quotes.saturating_add(1).min(6),
            "pre" => self.style.block = Some(Block::Code),
            "code" | "kbd" | "samp" => self.style.code = true,
            "b" | "strong" | "dt" | "summary" => self.style.bold = true,
            "s" | "strike" | "del" => self.style.strike = true,
            "dd" => self.style.block = Some(Block::Item { depth: 1 }),
            "ul" => self.lists.push(None),
            "ol" => self.lists.push(Some(tag.attr("start").and_then(|n| n.parse().ok()).unwrap_or(1))),
            "li" => {
                self.style.block = Some(Block::Item { depth: self.lists.len().saturating_sub(1).min(6) as u8 });
                self.marker = Some(if let Some(Some(next)) = self.lists.last_mut() {
                    let n = tag.attr("value").and_then(|v| v.parse().ok()).unwrap_or(*next);
                    *next = n.saturating_add(1);
                    format!("{n}. ")
                } else {
                    "• ".to_owned()
                });
            }
            "form" => self.summary.forms += 1,
            "a" => {
                if let Some(href) = tag.attr("href") {
                    self.summary.links += 1;
                    self.space();
                    self.link = Some((self.doc.text.len() as u32, entities(href).into_owned()));
                }
            }
            "img" => {
                self.summary.images += 1;
                let alt = entities(tag.attr("alt").unwrap_or_default());
                self.text(&crate::tr!(S::PreviewHtmlImage, alt = alt), Tone::Dim);
            }
            "table" => {
                self.summary.tables += 1;
                self.grid = Some(Grid { table: Table { align: Vec::new(), rows: Vec::new() }, cell: None, split: false });
            }
            "tr" | "td" | "th" => {
                if let Some(grid) = &mut self.grid {
                    let row = name == "tr";
                    if grid.table.rows.last().is_some_and(|cells| row || !cells.is_empty()) {
                        if self.used == TEXT_CHARS {
                            self.doc.truncated = true;
                            return;
                        }
                        self.doc.text.push(if row { '\n' } else { '\t' });
                        self.used += 1;
                    }
                    if row {
                        grid.table.rows.push(Vec::new());
                    } else {
                        grid.start(&self.doc, &tag);
                    }
                }
                self.style.bold |= name == "th";
            }
            _ => {}
        }
        self.stack.push(Element { name: tag.name, previous });
        if tag.empty {
            self.pop();
        }
    }
}

pub fn build(bytes: &[u8], source: bool, current: impl Fn() -> bool) -> Option<Doc> {
    if !current() {
        return None;
    }
    let (text, encoding) = decoded(&bytes[..bytes.len().min(TEXT_BYTES)]);
    let mut reader = Reader::default();
    for token in Tokens(&text) {
        if !current() {
            return None;
        }
        match token {
            Token::Open(tag) => reader.open(tag),
            Token::Close(name) => reader.end(&name),
            Token::Text(content) => reader.text(&content, Tone::Plain),
        }
    }
    while !reader.stack.is_empty() {
        reader.pop();
    }
    reader.paragraph();
    let mut doc = if source { text_doc(&text, syntax::by_ext("html")) } else { Doc { wrap: true, ..reader.doc } };
    doc.encoding = encoding;
    doc.truncated |= bytes.len() > TEXT_BYTES;
    doc.html = Some(Box::new(reader.summary));
    current().then_some(doc)
}

#[cfg(test)]
#[path = "../../test/preview/html.rs"]
mod tests;
