use quick_xml::events::Event;
use quick_xml::Reader;

const MAX_DEPTH: usize = 48;
const MAX_NODES: usize = 200_000;
const MAX_XMP_EVENTS: usize = 200_000;

#[derive(Default, Debug)]
pub(super) struct Meta {
    pub title: Option<String>,
    pub book_title: Option<String>,
    pub authors: Vec<String>,
    pub translators: Vec<String>,
    pub publisher: Option<String>,
    pub published: Option<String>,
    pub month: Option<String>,
    pub modified: Option<String>,
    pub description: Option<String>,
    pub genre: Vec<String>,
    pub isbn: Option<String>,
    pub identifier: Option<String>,
    pub language: Option<String>,
    pub rights: Option<String>,
    pub producer: Option<String>,
    pub series: Option<String>,
    pub number: Option<String>,
    pub volume: Option<String>,
    pub comments: Option<String>,
}

enum Node {
    List(Vec<Node>),
    Atom(Vec<u8>),
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
    nodes: usize,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while self.s.get(self.at).is_some_and(|b| b.is_ascii_whitespace()) {
            self.at += 1;
        }
    }

    fn string(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.at += 1;
        while let Some(&b) = self.s.get(self.at) {
            self.at += 1;
            match b {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.s.get(self.at) else { break };
                    self.at += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' | b'f' | b'v' | b'a' => out.push(b' '),
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.s.get(self.at) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push((v & 0xff) as u8);
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        out
    }

    fn item(&mut self, depth: usize) -> Option<Node> {
        self.skip_space();
        let &b = self.s.get(self.at)?;
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return None;
        }
        match b {
            b'(' => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    match self.s.get(self.at) {
                        None => break,
                        Some(b')') => {
                            self.at += 1;
                            break;
                        }
                        Some(_) if depth >= MAX_DEPTH => {
                            self.at += 1;
                        }
                        Some(_) => items.push(self.item(depth + 1)?),
                    }
                }
                Some(Node::List(items))
            }
            b')' => {
                self.at += 1;
                Some(Node::Atom(Vec::new()))
            }
            b'"' => Some(Node::Atom(self.string())),
            _ => {
                let start = self.at;
                while self.s.get(self.at).is_some_and(|&c| !c.is_ascii_whitespace() && c != b'(' && c != b')' && c != b'"') {
                    self.at += 1;
                }
                Some(Node::Atom(self.s.get(start..self.at).unwrap_or_default().to_vec()))
            }
        }
    }
}

fn atom(node: &Node) -> Option<String> {
    match node {
        Node::Atom(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Node::List(_) => None,
    }
}

pub(super) fn parse(text: &[u8], meta: &mut Meta) {
    let mut parser = Parser { s: text, at: 0, nodes: 0 };
    let mut xmp = Vec::new();
    while let Some(node) = parser.item(0) {
        let Node::List(items) = node else { continue };
        let head = items.first().and_then(atom).unwrap_or_default();
        if head.eq_ignore_ascii_case("metadata") {
            for entry in items.iter().skip(1) {
                if let Node::List(pair) = entry {
                    if let (Some(key), Some(value)) = (pair.first().and_then(atom), pair.get(1).and_then(atom)) {
                        apply(meta, &key, &value);
                    }
                }
            }
        } else if head.eq_ignore_ascii_case("xmp") {
            if let Some(value) = items.get(1).and_then(atom) {
                xmp.push(value);
            }
        }
    }
    for x in xmp {
        parse_xmp(&x, meta);
    }
}

fn set(slot: &mut Option<String>, value: &str) {
    let value = value.trim();
    if slot.is_none() && !value.is_empty() {
        *slot = Some(value.to_string());
    }
}

fn people(list: &mut Vec<String>, value: &str) {
    if !list.is_empty() {
        return;
    }
    for name in value.split(" and ").flat_map(|s| s.split(';')) {
        let name = name.trim();
        if !name.is_empty() && !list.iter().any(|n| n == name) {
            list.push(name.to_string());
        }
    }
}

fn apply(meta: &mut Meta, key: &str, value: &str) {
    match key.to_ascii_lowercase().as_str() {
        "title" => set(&mut meta.title, value),
        "booktitle" => set(&mut meta.book_title, value),
        "author" | "authors" => people(&mut meta.authors, value),
        "translator" | "translators" => people(&mut meta.translators, value),
        "publisher" => set(&mut meta.publisher, value),
        "year" | "date" => set(&mut meta.published, &date(value)),
        "month" => set(&mut meta.month, value),
        "creationdate" => set(&mut meta.published, &date(value)),
        "moddate" => set(&mut meta.modified, &date(value)),
        "subject" | "abstract" | "description" => set(&mut meta.description, value),
        "keywords" | "genre" => {
            if meta.genre.is_empty() {
                meta.genre = value.split([',', ';']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
            }
        }
        "isbn" => set(&mut meta.isbn, value),
        "doi" | "url" | "identifier" | "issn" => set(&mut meta.identifier, value),
        "language" | "lang" => set(&mut meta.language, value),
        "copyright" | "rights" => set(&mut meta.rights, value),
        "producer" | "creator" => set(&mut meta.producer, value),
        "series" => set(&mut meta.series, value),
        "number" => set(&mut meta.number, value),
        "volume" => set(&mut meta.volume, value),
        "note" | "annote" | "comment" | "comments" => set(&mut meta.comments, value),
        _ => {}
    }
}

pub(super) fn date(value: &str) -> String {
    let v = value.trim();
    let v = v.strip_prefix("D:").unwrap_or(v);
    let digits: String = v.chars().take_while(char::is_ascii_digit).collect();
    if digits.len() >= 8 {
        return format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8]);
    }
    let b = v.as_bytes();
    let full = b.len() >= 10 && b[..4].iter().all(u8::is_ascii_digit) && b[4] == b'-' && b[5..7].iter().all(u8::is_ascii_digit) && b[7] == b'-' && b[8..10].iter().all(u8::is_ascii_digit);
    if full {
        return v[..10].to_string();
    }
    v.to_string()
}

pub(super) fn month(value: &str) -> Option<u32> {
    const NAMES: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let v = value.trim().to_ascii_lowercase();
    if let Ok(n) = v.parse::<u32>() {
        return (1..=12).contains(&n).then_some(n);
    }
    NAMES.iter().position(|n| v.starts_with(n)).map(|i| i as u32 + 1)
}

fn local(name: &[u8]) -> String {
    let local = name.rsplit(|&b| b == b':').next().unwrap_or(name);
    String::from_utf8_lossy(local).to_ascii_lowercase()
}

#[derive(Default)]
struct Xmp {
    title: Vec<String>,
    creator: Vec<String>,
    description: Vec<String>,
    subject: Vec<String>,
    publisher: Vec<String>,
    date: Vec<String>,
    language: Vec<String>,
    identifier: Vec<String>,
    rights: Vec<String>,
    producer: Vec<String>,
    tool: Vec<String>,
    modified: Vec<String>,
    keywords: Vec<String>,
}

impl Xmp {
    fn slot(&mut self, name: &str) -> Option<&mut Vec<String>> {
        Some(match name {
            "title" => &mut self.title,
            "creator" => &mut self.creator,
            "description" => &mut self.description,
            "subject" => &mut self.subject,
            "publisher" => &mut self.publisher,
            "date" => &mut self.date,
            "language" => &mut self.language,
            "identifier" => &mut self.identifier,
            "rights" => &mut self.rights,
            "producer" => &mut self.producer,
            "creatortool" => &mut self.tool,
            "modifydate" => &mut self.modified,
            "keywords" => &mut self.keywords,
            _ => return None,
        })
    }
}

fn parse_xmp(xml: &str, meta: &mut Meta) {
    let mut reader = Reader::from_str(xml);
    let mut x = Xmp::default();
    let mut stack: Vec<String> = Vec::new();
    let mut text = String::new();
    for _ in 0..MAX_XMP_EVENTS {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                attributes(&e, &mut x);
                stack.push(local(e.name().as_ref()));
                text.clear();
            }
            Ok(Event::Empty(e)) => attributes(&e, &mut x),
            Ok(Event::Text(t)) => text.push_str(&t.decode().map(|c| c.into_owned()).unwrap_or_default()),
            Ok(Event::CData(t)) => text.push_str(&String::from_utf8_lossy(&t)),
            Ok(Event::GeneralRef(r)) => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    text.push(c);
                } else if let Ok(name) = r.decode() {
                    text.push_str(quick_xml::escape::resolve_predefined_entity(&name).unwrap_or(""));
                }
            }
            Ok(Event::End(_)) => {
                let Some(name) = stack.pop() else { break };
                let value = text.trim().to_string();
                text.clear();
                if value.is_empty() {
                    continue;
                }
                let owner = if name == "li" { stack.iter().rev().find(|n| *n != "alt" && *n != "seq" && *n != "bag").cloned() } else { Some(name) };
                if let Some(slot) = owner.and_then(|o| x.slot(&o)) {
                    if slot.len() < 64 {
                        slot.push(value);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    let first = |v: &Vec<String>| v.first().cloned().unwrap_or_default();
    set(&mut meta.title, &first(&x.title));
    if meta.authors.is_empty() {
        meta.authors = x.creator.clone();
    }
    set(&mut meta.description, &first(&x.description));
    if meta.genre.is_empty() {
        meta.genre = if x.subject.is_empty() { x.keywords.iter().flat_map(|k| k.split([',', ';'])).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() } else { x.subject.clone() };
    }
    set(&mut meta.publisher, &first(&x.publisher));
    set(&mut meta.published, &date(&first(&x.date)));
    set(&mut meta.language, &first(&x.language));
    for id in &x.identifier {
        let lower = id.to_ascii_lowercase();
        if let Some(isbn) = lower.strip_prefix("urn:isbn:").or_else(|| lower.strip_prefix("isbn:")) {
            set(&mut meta.isbn, isbn);
        } else {
            set(&mut meta.identifier, id);
        }
    }
    set(&mut meta.rights, &first(&x.rights));
    set(&mut meta.producer, &first(&x.producer));
    set(&mut meta.producer, &first(&x.tool));
    set(&mut meta.modified, &date(&first(&x.modified)));
}

fn attributes(e: &quick_xml::events::BytesStart, x: &mut Xmp) {
    for attr in e.attributes().flatten().take(64) {
        let name = local(attr.key.as_ref());
        if let (Some(slot), Ok(value)) = (x.slot(&name), attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)) {
            let value = value.trim().to_string();
            if !value.is_empty() && slot.len() < 64 {
                slot.push(value);
            }
        }
    }
}
