use super::{decode, GenToken, Tone};
use std::borrow::Cow;
use std::fmt::Write;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid { line: usize, column: usize },
    TooLarge,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub data: Arc<Data>,
    pub visible: Vec<u32>,
}

#[derive(Debug)]
pub struct Data {
    text: String,
    pub nodes: Vec<Node>,
    pub depth: u32,
    pub encoding: &'static str,
}

#[derive(Debug)]
pub struct Node {
    pub parent: u32,
    pub depth: u32,
    pub count: u32,
    key: u32,
    key_end: u32,
    start: u32,
    end: u32,
}

pub fn records(ext: &[u8]) -> bool {
    ext.eq_ignore_ascii_case(b"jsonl") || ext.eq_ignore_ascii_case(b"ndjson")
}

pub fn relaxed(ext: &[u8]) -> bool {
    ext.eq_ignore_ascii_case(b"jsonc") || ext.eq_ignore_ascii_case(b"json5")
}

fn string_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return i + 1,
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn invalid(bytes: &[u8], offset: usize) -> Error {
    let before = &bytes[..offset];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let column = before.iter().rev().take_while(|&&b| b != b'\n').count() + 1;
    Error::Invalid { line, column }
}

fn clean(text: String, current: &impl Fn() -> bool) -> Result<String, Error> {
    let mut bytes = text.into_bytes();
    let mut i = 0;
    let mut comma = None;
    while i < bytes.len() {
        if i % 4096 == 0 && !current() {
            return Err(Error::Cancelled);
        }
        let start = i;
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
                bytes[start..i].fill(b' ');
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && &bytes[i..i + 2] != b"*/" {
                    i += 1;
                }
                if i + 1 >= bytes.len() {
                    return Err(invalid(&bytes, start));
                }
                i += 2;
                for b in &mut bytes[start..i] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            c => {
                if let Some(at) = comma.take().filter(|_| matches!(c, b']' | b'}')) {
                    bytes[at] = b' ';
                }
                if c == b',' && bytes[..i].iter().rev().find(|b| !b.is_ascii_whitespace()).is_some_and(|b| !matches!(b, b'[' | b'{')) {
                    comma = Some(i);
                }
                i = if c == b'"' { string_end(&bytes, i) } else { i + 1 };
            }
        }
    }
    String::from_utf8(bytes).map_err(|e| invalid(e.as_bytes(), e.utf8_error().valid_up_to()))
}

fn validate(text: &str, line: usize) -> Result<(), Error> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).map(|_| ()).map_err(|e| Error::Invalid { line: line + e.line(), column: e.column().max(1) })
}

fn normalize(text: String, ext: &[u8], current: &impl Fn() -> bool) -> Result<String, Error> {
    if records(ext) {
        let mut array = String::with_capacity(text.len() + 2);
        array.push('[');
        for (i, line) in text.lines().enumerate() {
            if !current() {
                return Err(Error::Cancelled);
            }
            if line.trim().is_empty() {
                continue;
            }
            validate(line, i)?;
            if array.len() > 1 {
                array.push(',');
            }
            array.push_str(line);
        }
        array.push(']');
        return Ok(array);
    }
    let text = if relaxed(ext) { clean(text, current)? } else { text };
    validate(&text, 0)?;
    Ok(text)
}

pub fn parse(bytes: &[u8], ext: &[u8], current: impl Fn() -> bool) -> Result<Tree, Error> {
    if bytes.len() as u64 > super::PRETTY_FILE_LIMIT {
        return Err(Error::TooLarge);
    }
    if !current() {
        return Err(Error::Cancelled);
    }
    let (text, encoding) = decode(bytes);
    let text = normalize(text.into_owned(), ext, &current)?;
    let raw = text.as_bytes();
    let mut nodes: Vec<Node> = Vec::new();
    let mut visible = Vec::new();
    let (mut depth, mut max_depth, mut parent) = (0u32, 0, 0u32);
    let mut key = None;
    let mut i = 0;
    while i < raw.len() {
        if !current() {
            return Err(Error::Cancelled);
        }
        let start = i;
        let c = raw[i];
        match c {
            b' ' | b'\n' | b'\r' | b'\t' | b',' => {
                i += 1;
                continue;
            }
            b'}' | b']' => {
                i += 1;
                let node = &mut nodes[parent as usize];
                node.end = i as u32;
                parent = node.parent;
                depth -= 1;
                continue;
            }
            b'"' => {
                i = string_end(raw, i);
                let mut after = i;
                while raw.get(after).is_some_and(u8::is_ascii_whitespace) {
                    after += 1;
                }
                if raw.get(after) == Some(&b':') {
                    key = Some((start as u32, i as u32));
                    i = after + 1;
                    continue;
                }
            }
            b'{' | b'[' => i += 1,
            _ => {
                while i < raw.len() && !raw[i].is_ascii_whitespace() && !matches!(raw[i], b',' | b']' | b'}') {
                    i += 1;
                }
            }
        }
        let id = nodes.len() as u32;
        let index = if depth == 0 {
            0
        } else {
            let p = &mut nodes[parent as usize];
            p.count += 1;
            p.count - 1
        };
        let (key, key_end) = key.take().unwrap_or((index, 0));
        nodes.push(Node { parent, depth, count: 0, key, key_end, start: start as u32, end: i as u32 });
        max_depth = max_depth.max(depth);
        if depth <= 2 {
            visible.push(id);
        }
        if matches!(c, b'{' | b'[') {
            parent = id;
            depth += 1;
        }
    }
    if nodes.capacity() - nodes.len() >= 4096 {
        nodes.shrink_to_fit();
    }
    let data = Arc::new(Data { text, nodes, depth: max_depth, encoding });
    Ok(Tree { data, visible })
}

fn unquote(s: &str) -> Cow<'_, str> {
    let inner = &s[1..s.len() - 1];
    if inner.contains('\\') {
        if let Ok(value) = serde_json::from_str::<String>(s) {
            return Cow::Owned(value);
        }
    }
    Cow::Borrowed(inner)
}

fn formatted<'a>(scratch: Option<&'a mut String>, args: std::fmt::Arguments<'_>) -> Cow<'a, str> {
    let Some(out) = scratch else { return Cow::Owned(std::fmt::format(args)) };
    out.clear();
    let _ = out.write_fmt(args);
    Cow::Borrowed(out)
}

impl Data {
    pub fn retained_bytes(&self) -> usize {
        self.text.capacity() + self.nodes.capacity() * size_of::<Node>()
    }

    pub fn contains_descendant(&self, id: u32, child: u32) -> bool {
        child > id && self.nodes[child as usize].start < self.nodes[id as usize].end
    }

    pub fn raw(&self, id: u32) -> &str {
        let n = &self.nodes[id as usize];
        &self.text[n.start as usize..n.end as usize]
    }

    pub fn key(&self, id: u32) -> Cow<'_, str> {
        let n = &self.nodes[id as usize];
        if id == 0 {
            Cow::Borrowed("$")
        } else if n.key_end == 0 {
            Cow::Owned(n.key.to_string())
        } else {
            unquote(&self.text[n.key as usize..n.key_end as usize])
        }
    }

    pub fn label(&self, id: u32) -> Cow<'_, str> {
        self.label_in(id, None)
    }

    pub(crate) fn label_in<'a>(&'a self, id: u32, scratch: Option<&'a mut String>) -> Cow<'a, str> {
        let n = &self.nodes[id as usize];
        if id != 0 && n.key_end == 0 {
            formatted(scratch, format_args!("[{}]", n.key))
        } else {
            self.key(id)
        }
    }

    pub fn value(&self, id: u32) -> Cow<'_, str> {
        let raw = self.raw(id);
        if raw.starts_with('"') {
            unquote(raw)
        } else {
            Cow::Borrowed(raw)
        }
    }

    pub fn display(&self, id: u32) -> (Cow<'_, str>, Tone) {
        self.display_in(id, None)
    }

    pub(crate) fn display_in<'a>(&'a self, id: u32, scratch: Option<&'a mut String>) -> (Cow<'a, str>, Tone) {
        let n = &self.nodes[id as usize];
        let raw = self.raw(id);
        match raw.as_bytes()[0] {
            b'{' => (formatted(scratch, format_args!("{{{}}}", n.count)), Tone::Dim),
            b'[' => (formatted(scratch, format_args!("[{}]", n.count)), Tone::Dim),
            b'"' => (Cow::Borrowed(raw), Tone::String),
            b't' | b'f' => (Cow::Borrowed(raw), Tone::Keyword),
            b'n' => (Cow::Borrowed(raw), Tone::Comment),
            _ => (Cow::Borrowed(raw), Tone::Number),
        }
    }

    pub fn path(&self, mut id: u32) -> String {
        let mut chain = Vec::new();
        while id != 0 {
            chain.push(id);
            id = self.nodes[id as usize].parent;
        }
        let mut path = String::from("$");
        for id in chain.into_iter().rev() {
            let n = &self.nodes[id as usize];
            if n.key_end == 0 {
                let _ = write!(path, "[{}]", n.key);
            } else {
                let key = self.key(id);
                if !key.is_empty() && key.chars().enumerate().all(|(i, c)| matches!(c, '_' | '$') || c.is_alphabetic() || i != 0 && c.is_ascii_digit()) {
                    path.push('.');
                    path.push_str(&key);
                } else {
                    path.push('[');
                    path.push_str(&self.text[n.key as usize..n.key_end as usize]);
                    path.push(']');
                }
            }
        }
        path
    }
}

#[derive(Debug)]
pub struct Filter {
    pub gen: u64,
    pub cancel: GenToken,
    pub data: Arc<Data>,
    pub query: String,
}

impl Filter {
    pub fn run(&self) -> Option<Vec<u32>> {
        let mut rows = Vec::new();
        let mut lower = String::new();
        let mut index = String::new();
        let numeric = self.query.bytes().all(|b| b.is_ascii_digit());
        let mut matches = |s: &str| s.contains(&self.query) || super::lowercase_contains(s, &self.query, &mut lower);
        for (i, node) in self.data.nodes.iter().enumerate().rev() {
            if i % 1024 == 0 && !self.cancel.is_current(self.gen) {
                return None;
            }
            let id = i as u32;
            if rows.last().is_some_and(|&child| self.data.contains_descendant(id, child)) {
                rows.push(id);
                continue;
            }
            let key_matches = if id == 0 {
                false
            } else if node.key_end == 0 {
                numeric && formatted(Some(&mut index), format_args!("{}", node.key)).contains(&self.query)
            } else {
                matches(&self.data.key(id))
            };
            if key_matches || !matches!(self.data.raw(id).as_bytes()[0], b'[' | b'{') && matches(&self.data.value(id)) {
                rows.push(id);
            }
        }
        rows.reverse();
        Some(rows)
    }
}

#[cfg(test)]
#[path = "../../test/preview/json.rs"]
mod tests;
