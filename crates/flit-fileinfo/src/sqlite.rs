use flit_core::preview::document::{clip, Database, DbTable, MAX_CELL_CHARS, MAX_COLUMNS, MAX_ROWS, MAX_TABLES};
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

pub(crate) use flit_core::preview::document::SQLITE_MAGIC as MAGIC;
const MAX_PAGE_VISITS: usize = 8_000;
const MAX_PAYLOAD: usize = 64 << 10;
const MAX_TREE_DEPTH: usize = 24;
const MAX_SCHEMA_ROWS: usize = 4_000;
const CELL_BUDGET: usize = 160 << 10;
const BLOB_PREFIX: usize = 16;

struct Pages<'f> {
    file: &'f mut File,
    page_size: usize,
    usable: usize,
    count: u32,
    visits: usize,
    limit: usize,
    count_limit: usize,
    utf16: Option<bool>,
}

#[derive(Default)]
struct Walk {
    rows: Vec<(Option<i64>, Vec<u8>)>,
    want: usize,
    count: u64,
    complete: bool,
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for i in 0..9 {
        let byte = u64::from(*b.get(i)?);
        if i == 8 {
            return Some((v << 8 | byte, 9));
        }
        v = v << 7 | (byte & 0x7f);
        if byte & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

impl Pages<'_> {
    fn page(&mut self, n: u32) -> Option<Vec<u8>> {
        if n == 0 || n > self.count || self.visits >= self.limit {
            return None;
        }
        self.visits += 1;
        let mut buf = vec![0; self.page_size];
        self.file.seek(SeekFrom::Start(u64::from(n - 1) * self.page_size as u64)).ok()?;
        self.file.read_exact(&mut buf).ok()?;
        Some(buf)
    }

    fn payload(&mut self, page: &[u8], start: usize, total: u64, index: bool) -> Option<Vec<u8>> {
        let u = self.usable;
        let p = usize::try_from(total).ok()?;
        let x = if index { (u - 12) * 64 / 255 - 23 } else { u - 35 };
        let m = (u - 12) * 32 / 255 - 23;
        let local = if p <= x {
            p
        } else {
            let k = m + (p - m) % (u - 4);
            if k <= x {
                k
            } else {
                m
            }
        };
        let end = start.checked_add(local)?;
        let mut out = page.get(start..end)?.to_vec();
        let wanted = p.min(MAX_PAYLOAD);
        if p > local {
            let mut next = be32(page, end)?;
            while out.len() < wanted && next != 0 {
                let Some(overflow) = self.page(next) else { break };
                next = be32(&overflow, 0)?;
                let take = (u - 4).min(wanted - out.len());
                out.extend_from_slice(overflow.get(4..4 + take)?);
            }
        }
        out.truncate(wanted);
        Some(out)
    }

    fn walk(&mut self, n: u32, depth: usize, seen: &mut HashSet<u32>, w: &mut Walk) {
        let counted_enough = w.rows.len() >= w.want && self.visits >= self.count_limit;
        if counted_enough || depth > MAX_TREE_DEPTH || !seen.insert(n) || self.walk_page(n, depth, seen, w).is_none() {
            w.complete = false;
        }
    }

    fn walk_page(&mut self, n: u32, depth: usize, seen: &mut HashSet<u32>, w: &mut Walk) -> Option<()> {
        let page = self.page(n)?;
        let base = if n == 1 { 100 } else { 0 };
        let kind = *page.get(base)?;
        let (interior, index) = match kind {
            0x02 => (true, true),
            0x05 => (true, false),
            0x0a => (false, true),
            0x0d => (false, false),
            _ => return None,
        };
        let cells = be16(&page, base + 3)?;
        let pointers = base + if interior { 12 } else { 8 };
        for i in 0..cells {
            let at = be16(&page, pointers + 2 * i)?;
            if interior {
                self.walk(be32(&page, at)?, depth + 1, seen, w);
                if index {
                    let (len, used) = varint(page.get(at + 4..)?)?;
                    w.count += 1;
                    if w.rows.len() < w.want {
                        let payload = self.payload(&page, at + 4 + used, len, true)?;
                        w.rows.push((None, payload));
                    }
                }
                continue;
            }
            w.count += 1;
            if w.rows.len() >= w.want {
                continue;
            }
            let (len, used) = varint(page.get(at..)?)?;
            let (rowid, more) = if index { (None, 0) } else { varint(page.get(at + used..)?).map(|(r, m)| (Some(r as i64), m))? };
            let payload = self.payload(&page, at + used + more, len, index)?;
            w.rows.push((rowid, payload));
        }
        if interior {
            self.walk(be32(&page, base + 8)?, depth + 1, seen, w);
        }
        Some(())
    }

    fn tree(&mut self, root: u32, want: usize) -> Walk {
        let mut w = Walk { want, complete: true, ..Walk::default() };
        self.walk(root, 0, &mut HashSet::new(), &mut w);
        w
    }

    fn text(&self, bytes: &[u8]) -> String {
        match self.utf16 {
            Some(true) => encoding_rs::UTF_16LE.decode_without_bom_handling(bytes).0.into_owned(),
            Some(false) => encoding_rs::UTF_16BE.decode_without_bom_handling(bytes).0.into_owned(),
            None => String::from_utf8_lossy(bytes).into_owned(),
        }
    }

    fn record(&self, payload: &[u8]) -> Vec<Option<String>> {
        let mut values = Vec::new();
        let Some((header_len, used)) = varint(payload) else { return values };
        let Ok(header_len) = usize::try_from(header_len) else { return values };
        let Some(header) = payload.get(used..header_len.min(payload.len())) else { return values };
        let (mut at, mut body) = (0, header_len);
        while at < header.len() {
            let Some((serial, n)) = varint(&header[at..]) else { break };
            at += n;
            let size = match serial {
                0 | 8 | 9 | 10 | 11 => 0,
                1..=4 => serial as usize,
                5 => 6,
                6 | 7 => 8,
                s => ((s - 12) / 2) as usize,
            };
            let end = body.saturating_add(size);
            let bytes = payload.get(body..end.min(payload.len())).unwrap_or(&[]);
            let whole = end <= payload.len();
            body = end;
            values.push(match serial {
                0 => None,
                8 => Some("0".to_owned()),
                9 => Some("1".to_owned()),
                10 | 11 => Some("?".to_owned()),
                _ if !whole && serial < 12 => Some("…".to_owned()),
                1..=6 => {
                    let mut v = if bytes.first().is_some_and(|b| b & 0x80 != 0) { -1i64 } else { 0 };
                    for &b in bytes {
                        v = v << 8 | i64::from(b);
                    }
                    Some(v.to_string())
                }
                7 => Some(real(f64::from_be_bytes(bytes.try_into().unwrap_or_default()))),
                s if s % 2 == 0 => Some(blob(bytes, size)),
                _ => Some(if whole { self.text(bytes) } else { format!("{}…", self.text(bytes)) }),
            });
        }
        values
    }
}

fn real(v: f64) -> String {
    let size = v.abs();
    if v.is_finite() && (size >= 1e15 || (size < 1e-4 && size > 0.0)) {
        format!("{v:e}")
    } else if v.is_finite() && v.fract() == 0.0 {
        format!("{v:.1}")
    } else {
        v.to_string()
    }
}

fn blob(bytes: &[u8], size: usize) -> String {
    use std::fmt::Write;

    let mut out = String::with_capacity(2 * BLOB_PREFIX + 6);
    out.push_str("x'");
    for b in bytes.iter().take(BLOB_PREFIX) {
        let _ = write!(out, "{b:02X}");
    }
    if size > BLOB_PREFIX {
        out.push('…');
    }
    out.push('\'');
    out
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Columns {
    pub names: Vec<String>,
    pub alias: Option<usize>,
    pub key: Vec<usize>,
    pub real: Vec<usize>,
    pub without_rowid: bool,
}

fn closing(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (i, c) in s[open..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q || (q == '[' && c == ']') => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`' | '[') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0usize, None::<char>, 0);
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q || (q == '[' && c == ']') => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`' | '[') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, ',') if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn without_comments(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut quote: Option<char> = None;
    let mut rest = sql;
    while let Some(c) = rest.chars().next() {
        let end = match quote {
            None if rest.starts_with("--") => Some(rest.find('\n').unwrap_or(rest.len())),
            None if rest.starts_with("/*") => Some(rest[2..].find("*/").map_or(rest.len(), |i| i + 4)),
            _ => None,
        };
        if let Some(end) = end {
            out.push(' ');
            rest = &rest[end..];
            continue;
        }
        quote = match (quote, c) {
            (Some(q), c) if c == q => None,
            (None, '"' | '\'' | '`') => Some(c),
            (None, '[') => Some(']'),
            (open, _) => open,
        };
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn is_constraint(def: &str) -> bool {
    let word = def.trim_start().split(|c: char| c.is_whitespace() || c == '(').next().unwrap_or("");
    ["constraint", "primary", "unique", "check", "foreign"].iter().any(|k| word.eq_ignore_ascii_case(k))
}

fn is_virtual(rest: &str) -> bool {
    let mut outer = String::new();
    let (mut depth, mut quote) = (0usize, None::<char>);
    for c in rest.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '[') => quote = Some(']'),
            (None, '(') => {
                depth += 1;
                outer.push(' ');
            }
            (None, ')') => depth = depth.saturating_sub(1),
            (None, c) if depth == 0 => outer.push(c),
            _ => {}
        }
    }
    let has = |word: &str| outer.split_whitespace().any(|w| w.eq_ignore_ascii_case(word));
    has("as") && !has("stored")
}

fn identifier(s: &str) -> (String, &str) {
    let s = s.trim_start();
    let close = match s.chars().next() {
        Some('"') => Some('"'),
        Some('`') => Some('`'),
        Some('\'') => Some('\''),
        Some('[') => Some(']'),
        _ => None,
    };
    match close {
        Some(q) => match s[1..].find(q) {
            Some(end) => (s[1..1 + end].to_owned(), &s[2 + end..]),
            None => (s[1..].to_owned(), ""),
        },
        None => {
            let end = s.find(|c: char| c.is_whitespace() || c == '(' || c == ',').unwrap_or(s.len());
            (s[..end].to_owned(), &s[end..])
        }
    }
}

fn words(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

pub(crate) fn columns(sql: &str) -> Columns {
    let mut out = Columns::default();
    let sql = without_comments(sql);
    let sql = sql.as_str();
    let Some(open) = sql.find('(') else { return out };
    let Some(close) = closing(sql, open) else { return out };
    out.without_rowid = words(&sql[close + 1..]).contains("without rowid");
    let mut table_key: Vec<String> = Vec::new();
    let mut integer: Vec<bool> = Vec::new();
    for def in split_top(&sql[open + 1..close]) {
        if is_constraint(def) {
            if let Some(rest) = def.to_ascii_lowercase().find("primary").map(|at| &def[at..]) {
                if let Some(o) = rest.find('(') {
                    let inner = closing(rest, o).map_or(&rest[o + 1..], |c| &rest[o + 1..c]);
                    table_key = split_top(inner).into_iter().map(|k| identifier(k).0).collect();
                }
            }
            continue;
        }
        let (name, rest) = identifier(def);
        if name.is_empty() || is_virtual(rest) {
            continue;
        }
        let rest = words(rest);
        if rest.contains("primary key") {
            out.key.push(out.names.len());
        }
        let declared = rest.split(' ').next().unwrap_or("");
        integer.push(declared == "integer");
        if !declared.contains("int") && ["real", "floa", "doub"].iter().any(|t| declared.contains(t)) {
            out.real.push(out.names.len());
        }
        out.names.push(name);
    }
    if out.key.is_empty() {
        out.key = table_key.iter().filter_map(|k| out.names.iter().position(|n| n.eq_ignore_ascii_case(k))).collect();
    }
    if !out.without_rowid && out.key.len() == 1 && integer.get(out.key[0]) == Some(&true) {
        out.alias = Some(out.key[0]);
    }
    out
}

fn arranged(columns: &Columns, values: Vec<Option<String>>, rowid: Option<i64>) -> Vec<String> {
    let mut values = values;
    if columns.without_rowid && !columns.key.is_empty() && !columns.names.is_empty() {
        let order: Vec<usize> = columns.key.iter().copied().chain((0..columns.names.len()).filter(|i| !columns.key.contains(i))).collect();
        let mut placed = vec![None; columns.names.len()];
        for (value, &column) in values.into_iter().zip(&order) {
            placed[column] = value;
        }
        values = placed;
    }
    if let (Some(alias), Some(rowid)) = (columns.alias, rowid) {
        if values.len() <= alias {
            values.resize(alias + 1, None);
        }
        if values[alias].is_none() {
            values[alias] = Some(rowid.to_string());
        }
    }
    for &column in &columns.real {
        if let Some(Some(v)) = values.get_mut(column).filter(|v| v.as_deref().is_some_and(|s| s.parse::<i64>().is_ok())) {
            v.push_str(".0");
        }
    }
    let width = if columns.names.is_empty() { values.len() } else { columns.names.len() };
    values.resize(width, None);
    values.into_iter().take(MAX_COLUMNS).map(|v| v.map_or_else(|| "NULL".to_owned(), |v| clip(&v, MAX_CELL_CHARS))).collect()
}

pub(crate) fn read(file: &mut File) -> Option<Database> {
    read_within(file, MAX_PAGE_VISITS)
}

fn read_within(file: &mut File, limit: usize) -> Option<Database> {
    let len = file.metadata().ok()?.len();
    let head = crate::read_at(file, 0, 100)?;
    if !head.starts_with(MAGIC) {
        return None;
    }
    let raw = be16(&head, 16)?;
    let page_size = if raw == 1 { 65_536 } else { raw };
    if !page_size.is_power_of_two() || !(512..=65_536).contains(&page_size) {
        return None;
    }
    let usable = page_size.checked_sub(usize::from(head[20])).filter(|&u| u >= 480)?;
    let utf16 = match be32(&head, 56)? {
        2 => Some(true),
        3 => Some(false),
        _ => None,
    };
    let count = u32::try_from(len / page_size as u64).unwrap_or(u32::MAX);
    let mut pages = Pages { file, page_size, usable, count, visits: 0, limit, count_limit: limit, utf16 };
    let schema = pages.tree(1, MAX_SCHEMA_ROWS);
    let mut db = Database { truncated: !schema.complete, ..Database::default() };
    let mut tables = Vec::new();
    for (_, payload) in &schema.rows {
        let row = pages.record(payload);
        let field = |i: usize| row.get(i).cloned().flatten().unwrap_or_default();
        let (kind, name, root, sql) = (field(0), field(1), field(3).parse::<u32>().unwrap_or(0), field(4));
        if kind == "view" {
            db.views.push(clip(&name, MAX_CELL_CHARS));
            continue;
        }
        if kind != "table" || root == 0 || name.starts_with("sqlite_") {
            continue;
        }
        if tables.len() >= MAX_TABLES {
            db.truncated = true;
            continue;
        }
        tables.push((name, root, sql));
    }
    let mut budget = CELL_BUDGET;
    let mut left = tables.len();
    for (name, root, sql) in tables {
        if budget == 0 {
            db.truncated = true;
            break;
        }
        pages.count_limit = pages.visits + (limit - pages.visits) / left;
        left -= 1;
        let columns = columns(&sql);
        let walk = pages.tree(root, MAX_ROWS);
        let rows: Vec<Vec<String>> = walk.rows.iter().map(|(rowid, payload)| arranged(&columns, pages.record(payload), *rowid)).collect();
        let width = rows.iter().map(Vec::len).max().unwrap_or(0);
        let names = if columns.names.is_empty() { (1..=width).map(|i| i.to_string()).collect() } else { columns.names.iter().take(MAX_COLUMNS).map(|n| clip(n, MAX_CELL_CHARS)).collect() };
        let used: usize = rows.iter().flatten().map(String::len).sum();
        budget = budget.saturating_sub(used);
        db.tables.push(DbTable { name: clip(&name, MAX_CELL_CHARS), columns: names, rows, total: walk.count, more: !walk.complete });
    }
    Some(db)
}

#[cfg(test)]
#[path = "../test/sqlite.rs"]
mod tests;
