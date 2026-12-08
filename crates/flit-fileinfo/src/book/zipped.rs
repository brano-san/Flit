use crate::{picture, Cover, Field, Found, Section, MAX_ENTRY_BYTES, MAX_TEXT_BYTES};
use encoding_rs::{Encoding, UTF_8};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::io::{BufRead, Read, Seek};
use zip::ZipArchive;

pub(super) const MAX_ENTRIES: usize = 50_000;
const MAX_RATIO: u64 = 200;
const RATIO_FLOOR: u64 = 1 << 20;
const MAX_NODES: usize = 200_000;
const MAX_DEPTH: usize = 64;
const MAX_EVENTS: usize = 4_000_000;

pub(super) struct Zipped<R: Read + Seek> {
    zip: ZipArchive<R>,
    names: Vec<String>,
}

impl<R: Read + Seek> Zipped<R> {
    pub(super) fn open(reader: R) -> Option<Self> {
        let zip = ZipArchive::new(reader).ok()?;
        if zip.len() > MAX_ENTRIES {
            return None;
        }
        let names = (0..zip.len()).map(|i| zip.name_for_index(i).and_then(Result::ok).map(|n| n.into_owned()).unwrap_or_default()).collect();
        Some(Self { zip, names })
    }

    pub(super) fn names(&self) -> &[String] {
        &self.names
    }

    pub(super) fn find(&self, name: &str) -> Option<usize> {
        let name = name.trim_start_matches('/');
        if name.is_empty() {
            return None;
        }
        self.names.iter().position(|n| n == name).or_else(|| {
            let same = |n: &str| n.len() == name.len() && n.chars().zip(name.chars()).all(|(a, b)| a == b || (a == '\\' && b == '/') || a.to_lowercase().eq(b.to_lowercase()));
            self.names.iter().position(|n| same(n.trim_start_matches('/')))
        })
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    pub(super) fn read_index(&mut self, index: usize, cap: u64) -> Option<Vec<u8>> {
        let file = self.zip.by_index(index).ok()?;
        if file.is_dir() || file.encrypted() {
            return None;
        }
        let (size, packed) = (file.size(), file.compressed_size());
        if size > cap || packed > MAX_ENTRY_BYTES.saturating_mul(4) {
            return None;
        }
        if size > RATIO_FLOOR && size / packed.max(1) > MAX_RATIO {
            return None;
        }
        let mut out = Vec::with_capacity(size.min(1 << 20) as usize);
        file.take(cap.saturating_add(1)).read_to_end(&mut out).ok()?;
        (out.len() as u64 <= cap).then_some(out)
    }

    pub(super) fn read(&mut self, name: &str, cap: u64) -> Option<Vec<u8>> {
        let index = self.find(name)?;
        self.read_index(index, cap)
    }

    pub(super) fn xml(&mut self, name: &str) -> Option<Element> {
        parse(&self.read(name, MAX_TEXT_BYTES as u64)?)
    }

    pub(super) fn picture(&mut self, name: &str) -> Option<Cover> {
        picture_of(self.read(name, MAX_ENTRY_BYTES)?)
    }

    pub(super) fn stream(&mut self, index: usize) -> Option<zip::read::ZipFile<'_, R>> {
        let file = self.zip.by_index(index).ok()?;
        (!file.is_dir() && !file.encrypted()).then_some(file)
    }

    pub(super) fn relationships(&mut self, part: &str) -> Vec<Relationship> {
        let Some(xml) = self.xml(&rels_of(part)) else { return Vec::new() };
        xml.elements().filter(|e| e.is("Relationship") && !e.attr("TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("External"))).filter_map(|e| Some(Relationship { kind: e.attr("Type")?.trim().to_owned(), target: resolve(part, e.attr("Target")?)? })).collect()
    }
}

pub(super) fn picture_of(bytes: Vec<u8>) -> Option<Cover> {
    picture::sniff(&bytes).is_some().then_some(Cover::Encoded(bytes))
}

pub(super) struct Relationship {
    pub kind: String,
    pub target: String,
}

pub(super) fn related<'a>(rels: &'a [Relationship], suffix: &str) -> Option<&'a str> {
    rels.iter().find(|r| r.kind.to_ascii_lowercase().ends_with(suffix)).map(|r| r.target.as_str())
}

fn rels_of(part: &str) -> String {
    let part = part.trim_start_matches('/');
    match part.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None if part.is_empty() => "_rels/.rels".to_owned(),
        None => format!("_rels/{part}.rels"),
    }
}

pub(super) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let hex = |at: usize| bytes.get(at).and_then(|c| (*c as char).to_digit(16));
        match (b, hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    let href = href.split(['#', '?']).next().unwrap_or("");
    if href.is_empty() || href.contains("://") || href.to_ascii_lowercase().starts_with("data:") || href.to_ascii_lowercase().starts_with("mailto:") {
        return None;
    }
    let href = percent_decode(href).replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    if !href.starts_with('/') {
        if let Some((dir, _)) = base.trim_start_matches('/').rsplit_once('/') {
            parts.extend(dir.split('/'));
        }
    }
    for seg in href.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            seg => parts.push(seg),
        }
    }
    let path: Vec<&str> = parts.into_iter().filter(|s| !s.is_empty() && *s != ".").collect();
    (!path.is_empty()).then(|| path.join("/"))
}

pub(super) fn date(s: &str) -> String {
    let s = s.trim();
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    let dash = |at: usize| b.get(at) == Some(&b'-');
    if digits(0..4) && b.first() == Some(&b'0') {
        return String::new();
    }
    if digits(0..4) && dash(4) && digits(5..7) && dash(7) && digits(8..10) && !b.get(10).is_some_and(u8::is_ascii_digit) {
        return s.get(..10).unwrap_or(s).to_owned();
    }
    if digits(0..4) && dash(4) && digits(5..7) && !b.get(7).is_some_and(u8::is_ascii_digit) {
        return s.get(..7).unwrap_or(s).to_owned();
    }
    s.to_owned()
}

pub(super) fn number(s: &str) -> String {
    let s = s.trim();
    match s.split_once('.') {
        Some((whole, frac)) if !whole.is_empty() && whole.bytes().all(|c| c.is_ascii_digit()) && frac.bytes().all(|c| c == b'0') => whole.to_owned(),
        _ => s.to_owned(),
    }
}

pub(super) fn series(name: &str, index: Option<&str>) -> String {
    let name = crate::tidy(name);
    let index = index.map(number).filter(|n| !n.is_empty() && n != "0");
    match index {
        Some(n) if !name.is_empty() => format!("{name} #{n}"),
        _ => name,
    }
}

pub(super) fn core_properties(xml: &Element, found: &mut Found, has_title: bool) {
    let get = |name: &str| xml.elements().filter(|e| e.is(name)).map(Element::text).find(|t| !t.trim().is_empty());
    if !has_title {
        if let Some(t) = get("title") {
            found.field(Section::Book, Field::Title, t);
        }
    }
    for creator in xml.elements().filter(|e| e.is("creator")) {
        found.field(Section::Book, Field::Authors, creator.text());
    }
    if let Some(v) = get("subject") {
        found.field(Section::Book, Field::Subject, v);
    }
    if let Some(v) = get("keywords") {
        found.field(Section::Book, Field::Keywords, v);
    }
    if let Some(v) = get("description") {
        found.field(Section::Book, Field::Description, strip_markup(&v));
    }
    if let Some(v) = get("category") {
        found.field(Section::Book, Field::Genre, v);
    }
    if let Some(v) = get("language") {
        found.field(Section::Book, Field::Language, v);
    }
    if let Some(v) = get("created") {
        found.field(Section::Book, Field::Created, date(&v));
    }
    if let Some(v) = get("modified") {
        found.field(Section::Book, Field::Modified, date(&v));
    }
    if let Some(v) = get("identifier") {
        found.field(Section::Book, Field::Identifier, v);
    }
}

pub(super) enum Node {
    Element(Element),
    Text(String),
}

#[derive(Default)]
pub(super) struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

const INLINE: &[&str] = &["a", "b", "i", "u", "em", "strong", "span", "sup", "sub", "small", "code", "emphasis", "strikethrough", "style", "font", "abbr", "cite", "q", "s", "tt", "big", "mark"];

impl Element {
    pub(super) fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    pub(super) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub(super) fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            Node::Text(_) => None,
        })
    }

    pub(super) fn child(&self, name: &str) -> Option<&Element> {
        self.elements().find(|e| e.is(name))
    }

    pub(super) fn path(&self, names: &[&str]) -> Option<&Element> {
        names.iter().try_fold(self, |e, n| e.child(n))
    }

    pub(super) fn find(&self, name: &str) -> Option<&Element> {
        self.elements().find_map(|e| if e.is(name) { Some(e) } else { e.find(name) })
    }

    pub(super) fn find_all<'a>(&'a self, name: &str, out: &mut Vec<&'a Element>) {
        for e in self.elements() {
            if e.is(name) {
                out.push(e);
            } else {
                e.find_all(name, out);
            }
        }
    }

    pub(super) fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        for n in &self.children {
            if out.len() > MAX_TEXT_BYTES {
                return;
            }
            match n {
                Node::Text(t) => out.push_str(t),
                Node::Element(e) => {
                    let block = !INLINE.iter().any(|i| e.is(i));
                    if block {
                        out.push(' ');
                    }
                    e.collect_text(out);
                    if block {
                        out.push(' ');
                    }
                }
            }
        }
    }
}

pub(super) fn entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control() || c.is_whitespace());
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" | "ensp" | "emsp" | "thinsp" => ' ',
        "shy" | "zwnj" | "zwj" => '\u{AD}',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "laquo" => '«',
        "raquo" => '»',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "bdquo" => '„',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "bull" => '•',
        "middot" => '·',
        "deg" => '°',
        "euro" => '€',
        "sect" => '§',
        "para" => '¶',
        "times" => '×',
        _ => return None,
    })
}

pub(super) fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at).unwrap_or(""));
        let tail = rest.get(at + 1..).unwrap_or("");
        let end = tail.char_indices().take(12).find(|&(_, c)| c == ';').map(|(i, _)| i);
        match end.and_then(|e| Some((e, entity(tail.get(..e)?)?))) {
            Some((e, c)) => {
                if c != '\u{AD}' {
                    out.push(c);
                }
                rest = tail.get(e + 1..).unwrap_or("");
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

pub(super) fn strip_markup(s: &str) -> String {
    if !s.contains('<') {
        return unescape(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('<') {
        out.push_str(rest.get(..open).unwrap_or(""));
        let tag = rest.get(open + 1..).unwrap_or("");
        match tag.find('>') {
            Some(close) => {
                let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
                if !INLINE.iter().any(|i| name.eq_ignore_ascii_case(i)) {
                    out.push(' ');
                }
                rest = tag.get(close + 1..).unwrap_or("");
            }
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    unescape(&out)
}

pub(super) fn encoding_of(head: &[u8]) -> &'static Encoding {
    if let Some((e, _)) = Encoding::for_bom(head) {
        return e;
    }
    match head {
        [0x3C, 0, 0x3F, 0, ..] => return encoding_rs::UTF_16LE,
        [0, 0x3C, 0, 0x3F, ..] => return encoding_rs::UTF_16BE,
        _ => {}
    }
    let head = head.get(..head.len().min(512)).unwrap_or(head);
    let Some(decl_end) = head.windows(2).position(|w| w == b"?>") else { return UTF_8 };
    let decl = head.get(..decl_end).unwrap_or(&[]);
    let Some(at) = decl.windows(8).position(|w| w.eq_ignore_ascii_case(b"encoding")) else { return UTF_8 };
    let rest = decl.get(at + 8..).unwrap_or(&[]);
    let rest: Vec<u8> = rest.iter().copied().skip_while(|c| c.is_ascii_whitespace() || *c == b'=').collect();
    let Some((&quote, value)) = rest.split_first() else { return UTF_8 };
    if quote != b'"' && quote != b'\'' {
        return UTF_8;
    }
    let label: Vec<u8> = value.iter().copied().take_while(|&c| c != quote).collect();
    match Encoding::for_label(&label) {
        Some(e) if e == encoding_rs::UTF_16LE || e == encoding_rs::UTF_16BE => UTF_8,
        Some(e) => e,
        None => UTF_8,
    }
}

pub(super) fn decode_document(bytes: &[u8]) -> String {
    let encoding = encoding_of(bytes);
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

pub(super) fn reader<R: BufRead>(source: R) -> Reader<R> {
    let mut reader = Reader::from_reader(source);
    let config = reader.config_mut();
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    config.allow_dangling_amp = true;
    config.check_comments = false;
    config.expand_empty_elements = false;
    reader
}

pub(super) struct Builder {
    stack: Vec<Element>,
    root: Option<Element>,
    nodes: usize,
    overflow: usize,
    encoding: &'static Encoding,
}

impl Builder {
    pub(super) fn new(encoding: &'static Encoding) -> Self {
        Self { stack: Vec::new(), root: None, nodes: 0, overflow: 0, encoding }
    }

    fn text_of(&self, raw: &[u8]) -> String {
        let (text, _) = self.encoding.decode_without_bom_handling(raw);
        text.into_owned()
    }

    pub(super) fn open(&mut self, e: &BytesStart<'_>, empty: bool) {
        if self.root.is_some() {
            return;
        }
        if self.overflow > 0 || self.stack.len() >= MAX_DEPTH || self.nodes >= MAX_NODES {
            if !empty {
                self.overflow += 1;
            }
            return;
        }
        self.nodes += 1;
        let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
        let mut attrs = Vec::new();
        for a in e.attributes().with_checks(false).flatten().take(64) {
            if a.key.as_ref() == b"xmlns" || a.key.prefix().is_some_and(|p| p.as_ref() == b"xmlns") {
                continue;
            }
            let key = String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned();
            let value = unescape(&self.text_of(&a.value));
            attrs.push((key, value));
        }
        let element = Element { name, attrs, children: Vec::new() };
        if empty {
            self.attach(element);
        } else {
            self.stack.push(element);
        }
    }

    pub(super) fn close(&mut self) {
        if self.overflow > 0 {
            self.overflow -= 1;
            return;
        }
        if let Some(done) = self.stack.pop() {
            self.attach(done);
        }
    }

    fn attach(&mut self, element: Element) {
        match self.stack.last_mut() {
            Some(parent) => parent.children.push(Node::Element(element)),
            None => {
                if self.root.is_none() {
                    self.root = Some(element);
                }
            }
        }
    }

    pub(super) fn push_text(&mut self, text: &str) {
        let Some(top) = self.stack.last_mut() else { return };
        if let Some(Node::Text(t)) = top.children.last_mut() {
            if t.len() < MAX_TEXT_BYTES {
                t.push_str(text);
            }
            return;
        }
        if self.nodes < MAX_NODES {
            self.nodes += 1;
            top.children.push(Node::Text(text.to_owned()));
        }
    }

    pub(super) fn feed(&mut self, event: &Event<'_>) {
        match event {
            Event::Start(e) => self.open(e, false),
            Event::Empty(e) => self.open(e, true),
            Event::End(_) => self.close(),
            Event::Text(t) => {
                let text = self.text_of(t);
                self.push_text(&text);
            }
            Event::CData(t) => {
                let text = self.text_of(t);
                self.push_text(&text);
            }
            Event::GeneralRef(r) => {
                let name = String::from_utf8_lossy(r);
                match entity(&name) {
                    Some('\u{AD}') => {}
                    Some(c) => self.push_text(c.encode_utf8(&mut [0; 4])),
                    None => self.push_text(&format!("&{name};")),
                }
            }
            _ => {}
        }
    }

    pub(super) fn done(&self) -> bool {
        self.root.is_some()
    }

    pub(super) fn finish(mut self) -> Option<Element> {
        self.overflow = 0;
        while !self.stack.is_empty() {
            self.close();
        }
        self.root
    }
}

pub(super) fn parse(bytes: &[u8]) -> Option<Element> {
    let text = decode_document(bytes);
    let mut reader = reader(text.as_bytes());
    let mut builder = Builder::new(UTF_8);
    let mut buf = Vec::new();
    for _ in 0..MAX_EVENTS {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) | Err(_) => break,
            Ok(event) => builder.feed(&event),
        }
        if builder.done() {
            break;
        }
    }
    builder.finish()
}

#[cfg(test)]
#[path = "../../test/zipped.rs"]
pub(super) mod tests;
