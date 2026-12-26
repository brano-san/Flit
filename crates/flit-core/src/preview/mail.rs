use super::document::{clip, escape, html_doc, HEAD};
use super::{Doc, TEXT_BYTES};
use crate::i18n::S;
use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

pub const MAIL_BYTES: usize = 4 << 20;
const MAX_DEPTH: usize = 8;
const MAX_PARTS: usize = 256;
const MAX_ATTACHMENTS: usize = 64;
const MAX_FIELD_CHARS: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    From,
    To,
    Cc,
    Date,
    Subject,
}

impl Field {
    const ALL: [(Field, &'static str); 5] = [(Field::From, "from"), (Field::To, "to"), (Field::Cc, "cc"), (Field::Date, "date"), (Field::Subject, "subject")];

    fn label(self) -> &'static str {
        match self {
            Field::From => S::PreviewDocumentFrom.t(),
            Field::To => S::PreviewDocumentTo.t(),
            Field::Cc => S::PreviewDocumentCc.t(),
            Field::Date => S::PreviewDocumentDate.t(),
            Field::Subject => S::PreviewDocumentSubject.t(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mail {
    pub fields: Vec<(Field, String)>,
    pub html: Option<String>,
    pub text: Option<String>,
    pub attachments: Vec<(String, u64)>,
}

type Headers = Vec<(String, String)>;

fn split(bytes: &[u8]) -> (&[u8], &[u8]) {
    let mut at = 0;
    while at < bytes.len() {
        let end = bytes[at..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |i| at + i);
        let line = &bytes[at..end];
        if line.is_empty() || line == b"\r" {
            return (&bytes[..at], &bytes[(end + 1).min(bytes.len())..]);
        }
        at = end + 1;
    }
    (bytes, &[])
}

fn headers(raw: &[u8]) -> Headers {
    let mut out: Headers = Vec::new();
    for (i, line) in raw.split(|&b| b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if i == 0 && line.starts_with(b"From ") {
            continue;
        }
        if line.first().is_some_and(|&b| b == b' ' || b == b'\t') {
            if let Some((_, value)) = out.last_mut() {
                value.push(' ');
                value.push_str(header_text(line).trim());
            }
            continue;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else { continue };
        let name = String::from_utf8_lossy(&line[..colon]).trim().to_ascii_lowercase();
        if !name.is_empty() && !name.contains(' ') {
            out.push((name, header_text(&line[colon + 1..]).trim().to_owned()));
        }
    }
    out
}

fn header_text(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_owned(),
        Err(_) => WINDOWS_1252.decode_without_bom_handling(raw).0.into_owned(),
    }
}

fn header<'h>(headers: &'h Headers, name: &str) -> Option<&'h str> {
    headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn charset(label: &str) -> &'static Encoding {
    Encoding::for_label(label.trim().as_bytes()).unwrap_or(UTF_8)
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

fn quoted_printable(bytes: &[u8], underscores: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'=' if bytes.get(i + 1) == Some(&b'\r') && bytes.get(i + 2) == Some(&b'\n') => i += 3,
            b'=' if bytes.get(i + 1) == Some(&b'\n') => i += 2,
            b'=' => match (bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 3;
                }
                _ => {
                    out.push(b'=');
                    i += 1;
                }
            },
            b'_' if underscores => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn sextet(b: u8) -> Option<u32> {
    Some(u32::from(match b {
        b'A'..=b'Z' => b - b'A',
        b'a'..=b'z' => b - b'a' + 26,
        b'0'..=b'9' => b - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    }))
}

fn base64(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for v in bytes.iter().filter_map(|&b| sextet(b)) {
        acc = (acc << 6 | v) & 0xFF_FFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn base64_len(bytes: &[u8]) -> u64 {
    bytes.iter().filter(|&&b| sextet(b).is_some()).count() as u64 * 3 / 4
}

#[derive(Default)]
struct Joined {
    text: String,
    encoding: Option<&'static Encoding>,
    bytes: Vec<u8>,
}

impl Joined {
    fn push(&mut self, encoding: &'static Encoding, bytes: &[u8]) {
        if self.encoding != Some(encoding) || !encoding.is_ascii_compatible() {
            self.flush();
            self.encoding = Some(encoding);
        }
        self.bytes.extend_from_slice(bytes);
    }

    fn flush(&mut self) {
        if let Some(encoding) = self.encoding.take() {
            self.text.push_str(&encoding.decode_without_bom_handling(&self.bytes).0);
            self.bytes.clear();
        }
    }
}

fn words(value: &str) -> String {
    let mut out = Joined::default();
    let mut rest = value;
    let mut after_word = false;
    while let Some(start) = rest.find("=?") {
        let before = &rest[..start];
        match encoded_word(&rest[start..]) {
            Some((encoding, bytes, len)) => {
                if !(after_word && before.chars().all(char::is_whitespace)) {
                    out.push(UTF_8, before.as_bytes());
                }
                out.push(encoding, &bytes);
                rest = &rest[start + len..];
                after_word = true;
            }
            None => {
                out.push(UTF_8, &rest.as_bytes()[..start + 2]);
                rest = &rest[start + 2..];
                after_word = false;
            }
        }
    }
    out.push(UTF_8, rest.as_bytes());
    out.flush();
    out.text
}

fn encoded_word(s: &str) -> Option<(&'static Encoding, Vec<u8>, usize)> {
    let body = s.strip_prefix("=?")?;
    let (label, rest) = body.split_once('?')?;
    let (mode, rest) = rest.split_once('?')?;
    let end = rest.find("?=")?;
    let data = &rest[..end];
    if label.len() > 40 || data.contains(char::is_whitespace) {
        return None;
    }
    let bytes = match mode {
        "B" | "b" => base64(data.as_bytes()),
        "Q" | "q" => quoted_printable(data.as_bytes(), true),
        _ => return None,
    };
    let len = 2 + label.len() + 1 + mode.len() + 1 + end + 2;
    let label = label.split('*').next().unwrap_or(label);
    Some((charset(label), bytes, len))
}

fn params(value: &str) -> (String, Vec<(String, String)>) {
    let mut parts = Vec::new();
    let (mut current, mut quoted, mut escaped) = (String::new(), false, false);
    for c in value.chars() {
        match c {
            _ if escaped => {
                current.push(c);
                escaped = false;
            }
            '\\' if quoted => escaped = true,
            '"' => {
                current.push(c);
                quoted = !quoted;
            }
            ';' if !quoted => parts.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    parts.push(current);
    let kind = parts.first().map(|p| p.trim().to_ascii_lowercase()).unwrap_or_default();
    let mut found: Vec<(String, String)> = Vec::new();
    let mut continued: Vec<(String, usize, bool, String)> = Vec::new();
    for part in parts.iter().skip(1) {
        let Some((key, value)) = part.split_once('=') else { continue };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        let value = value.strip_prefix('"').unwrap_or(value);
        let value = value.strip_suffix('"').unwrap_or(value).to_owned();
        let (base, extended) = match key.strip_suffix('*') {
            Some(base) => (base.to_owned(), true),
            None => (key.clone(), false),
        };
        match base.rsplit_once('*').and_then(|(name, n)| Some((name.to_owned(), n.parse::<usize>().ok()?))) {
            Some((name, n)) => continued.push((name, n, extended, value)),
            None => found.push((base, joined_value([(extended, value.as_str())]))),
        }
    }
    continued.sort();
    for pieces in continued.chunk_by(|a, b| a.0 == b.0) {
        found.push((pieces[0].0.clone(), joined_value(pieces.iter().map(|(_, _, extended, value)| (*extended, value.as_str())))));
    }
    (kind, found)
}

fn joined_value<'v>(pieces: impl IntoIterator<Item = (bool, &'v str)>) -> String {
    let mut encoding = UTF_8;
    let mut out = Vec::new();
    for (i, (extended, value)) in pieces.into_iter().enumerate() {
        if !extended {
            out.extend_from_slice(value.as_bytes());
        } else if let Some((label, text)) = value.split_once('\'').and_then(|(label, rest)| Some((label, rest.split_once('\'')?.1))).filter(|_| i == 0) {
            encoding = charset(label);
            percent(text, &mut out);
        } else {
            percent(value, &mut out);
        }
    }
    encoding.decode_without_bom_handling(&out).0.into_owned()
}

fn percent(text: &str, out: &mut Vec<u8>) {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push(h << 4 | l);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
}

fn param<'p>(params: &'p [(String, String)], name: &str) -> Option<&'p str> {
    params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

fn parts<'b>(body: &'b [u8], boundary: &str) -> Vec<&'b [u8]> {
    let delimiter = format!("--{boundary}");
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut at = 0;
    while at < body.len() && out.len() < MAX_PARTS {
        let end = body[at..].iter().position(|&b| b == b'\n').map_or(body.len(), |i| at + i);
        let line = body[at..end].strip_suffix(b"\r").unwrap_or(&body[at..end]);
        let line = line.trim_ascii_end();
        if let Some(rest) = line.strip_prefix(delimiter.as_bytes()) {
            if rest.is_empty() || rest == b"--" {
                if let Some(s) = start {
                    let mut stop = at.saturating_sub(1).max(s);
                    if stop > s && body[stop - 1] == b'\r' {
                        stop -= 1;
                    }
                    out.push(&body[s..stop]);
                }
                if rest == b"--" {
                    return out;
                }
                start = Some((end + 1).min(body.len()));
            }
        }
        at = end + 1;
    }
    if let Some(s) = start.filter(|&s| s < body.len()) {
        out.push(&body[s..]);
    }
    out
}

fn decoded(body: &[u8], encoding: &str) -> Vec<u8> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => base64(body),
        "quoted-printable" => quoted_printable(body, false),
        _ => body.to_vec(),
    }
}

fn text_of(bytes: &[u8], label: Option<&str>) -> String {
    match label {
        Some(label) => charset(label).decode(bytes).0.into_owned(),
        None => super::decode(bytes).0.into_owned(),
    }
}

fn walk(entity: &[u8], depth: usize, mail: &mut Mail) {
    let (raw, body) = split(entity);
    let headers = headers(raw);
    if depth == 0 {
        for (field, name) in Field::ALL {
            if let Some(v) = header(&headers, name).map(words).filter(|v| !v.trim().is_empty()) {
                mail.fields.push((field, clip(v.trim(), MAX_FIELD_CHARS)));
            }
        }
    }
    let (kind, type_params) = params(header(&headers, "content-type").unwrap_or("text/plain"));
    let kind = if kind.is_empty() { "text/plain".to_owned() } else { kind };
    let (disposition, disposition_params) = params(header(&headers, "content-disposition").unwrap_or(""));
    let encoding = header(&headers, "content-transfer-encoding").unwrap_or("");
    if kind.starts_with("multipart/") && depth < MAX_DEPTH {
        if let Some(boundary) = param(&type_params, "boundary").filter(|b| !b.is_empty()) {
            for part in parts(body, boundary) {
                walk(part, depth + 1, mail);
            }
            return;
        }
    }
    let name = param(&disposition_params, "filename").or_else(|| param(&type_params, "name")).map(words);
    let text = kind == "text/plain" || kind == "text/html";
    let attached = disposition == "attachment" || !text || (name.is_some() && disposition != "inline");
    let slot = if kind == "text/html" { &mut mail.html } else { &mut mail.text };
    if attached || slot.is_some() {
        if mail.attachments.len() < MAX_ATTACHMENTS && (attached || name.is_some()) {
            let size = if encoding.trim().eq_ignore_ascii_case("base64") { base64_len(body) } else { body.len() as u64 };
            let fallback = if kind == "message/rfc822" { "message.eml".to_owned() } else { kind.clone() };
            mail.attachments.push((clip(name.unwrap_or(fallback).trim(), MAX_FIELD_CHARS), size));
        }
        return;
    }
    *slot = Some(text_of(&decoded(body, encoding), param(&type_params, "charset")));
}

pub fn parse(bytes: &[u8]) -> Mail {
    let mut mail = Mail::default();
    walk(bytes, 0, &mut mail);
    mail
}

fn tag_from(lower: &str, from: usize, open: &str) -> Option<usize> {
    lower[from..].match_indices(open).map(|(i, _)| from + i).find(|&i| lower.as_bytes().get(i + open.len()).is_none_or(|&c| matches!(c, b'>' | b'/') || c.is_ascii_whitespace()))
}

fn without(html: &str, tag: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let (open, close) = (format!("<{tag}"), format!("</{tag}"));
    let after = |start: usize| lower[start..].find('>').map_or(html.len(), |i| start + i + 1);
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    while let Some(start) = tag_from(&lower, at, &open) {
        out.push_str(&html[at..start]);
        at = match tag_from(&lower, start, &close) {
            Some(end) => after(end),
            None if tag == "head" => after(start),
            None => html.len(),
        };
    }
    out.push_str(&html[at..]);
    out
}

fn body_of(html: &str) -> &str {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<body").and_then(|i| lower[i..].find('>').map(|j| i + j + 1)).unwrap_or(0);
    let end = lower.rfind("</body>").filter(|&e| e >= start).unwrap_or(html.len());
    &html[start..end]
}

pub fn doc(bytes: &[u8], truncated: bool, decimal: bool, current: impl Fn() -> bool) -> Option<Doc> {
    let mail = parse(bytes);
    let mut out = String::from(HEAD);
    for (field, value) in &mail.fields {
        out.push_str("<p><b>");
        escape(&mut out, field.label());
        out.push_str(":</b> ");
        escape(&mut out, value);
        out.push_str("</p>");
    }
    if !mail.attachments.is_empty() {
        out.push_str("<p><b>");
        escape(&mut out, S::PreviewDocumentAttachments.t());
        out.push_str(":</b></p><ul>");
        for (name, size) in &mail.attachments {
            out.push_str("<li>");
            escape(&mut out, name);
            let mut amount = String::new();
            crate::fmt::size_in(&mut amount, *size, decimal);
            out.push_str(" (");
            escape(&mut out, &amount);
            out.push_str(")</li>");
        }
        out.push_str("</ul>");
    }
    out.push_str("<hr>");
    let room = TEXT_BYTES.saturating_sub(out.len());
    let mut body = match (&mail.html, &mail.text) {
        (Some(html), _) => ["style", "script", "head", "title"].iter().fold(body_of(html).to_owned(), |h, tag| without(&h, tag)),
        (None, Some(text)) => {
            let mut b = String::new();
            for para in text.replace("\r\n", "\n").split("\n\n").filter(|p| !p.trim().is_empty()) {
                b.push_str("<p>");
                for (i, line) in para.lines().enumerate() {
                    if i > 0 {
                        b.push_str("<br>");
                    }
                    escape(&mut b, line);
                }
                b.push_str("</p>");
                if b.len() > room {
                    break;
                }
            }
            b
        }
        (None, None) => String::new(),
    };
    let cut = body.len() > room;
    if cut {
        let mut end = room;
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        body.truncate(end);
    }
    out.push_str(&body);
    html_doc(&out, truncated || cut, current)
}

#[cfg(test)]
#[path = "../../test/preview/mail.rs"]
mod tests;
