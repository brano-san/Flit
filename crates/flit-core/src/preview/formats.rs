use super::{build, decode, text_prefix, Alignment, Block, Doc, Kind, Run, Table, Tone};

fn styled_text(ext: &[u8]) -> bool {
    const TYPES: &[&[u8]] = &[b"csv", b"tsv", b"log", b"err", b"trace", b"m3u", b"m3u8", b"srt", b"vtt", b"lrc", b"ics", b"vcf", b"vcard", b"vcs"];
    TYPES.iter().any(|e| ext.eq_ignore_ascii_case(e))
}

pub fn is_json(kind: Kind) -> bool {
    matches!(kind, Kind::Code(i) if super::syntax::SYNTAXES.get(i as usize).is_some_and(|s| s.name == "JSON"))
}

pub fn is_html(ext: &[u8]) -> bool {
    [b"html".as_slice(), b"htm", b"xhtml", b"shtml"].iter().any(|e| ext.eq_ignore_ascii_case(e))
}

pub fn has_source(kind: Kind, ext: &[u8]) -> bool {
    const RENDERED: &[&[u8]] = &[b"csv", b"tsv", b"fb2", b"eml"];
    matches!(kind, Kind::Markdown | Kind::Rtf) || is_json(kind) || is_html(ext) || super::is_svg(ext) || RENDERED.iter().any(|e| ext.eq_ignore_ascii_case(e))
}

pub fn build_file(kind: Kind, ext: &[u8], bytes: &[u8]) -> Doc {
    if kind != Kind::Text || !styled_text(ext) {
        return build(kind, bytes);
    }
    let lower = ext.to_ascii_lowercase();
    let ext = lower.as_slice();
    let (text, encoding) = decode(bytes);
    let (text, truncated) = text_prefix(&text);
    let mut doc = Doc { encoding, truncated, wrap: true, ..Default::default() };
    if matches!(ext, b"csv" | b"tsv") {
        let separators: &[char] = if ext == b"tsv" { &['\t'] } else { &[',', ';'] };
        let rows = if truncated { text.rfind('\n').map_or("", |end| &text[..=end]) } else { text };
        for &separator in separators {
            if let Some((table, runs, text)) = grid(rows, separator) {
                doc.tables.push(table);
                doc.runs = runs;
                doc.text = text;
                doc.para(Block::Table(0));
                return doc;
            }
        }
        return build(kind, bytes);
    }
    for line in text.lines() {
        let mut block = Block::Body;
        match ext {
            b"log" | b"err" | b"trace" => {
                let level = line.split(|c: char| !c.is_ascii_alphabetic()).filter(|s| !s.is_empty()).take(6).find_map(|s| match s.to_ascii_lowercase().as_str() {
                    "error" | "fatal" | "panic" | "critical" => Some(Tone::Removed),
                    "warn" | "warning" => Some(Tone::Number),
                    "debug" | "trace" => Some(Tone::Dim),
                    "info" | "success" => Some(Tone::Added),
                    _ => None,
                });
                doc.mono = true;
                doc.run(line, level.unwrap_or(Tone::Plain), level == Some(Tone::Removed), true);
            }
            b"m3u" | b"m3u8" => {
                if line.starts_with('#') {
                    doc.run(line, Tone::Dim, line.starts_with("#EXTINF"), false);
                } else {
                    block = Block::Item { depth: 0 };
                    doc.run(line, Tone::Plain, false, false);
                }
            }
            b"srt" | b"vtt" | b"lrc" => {
                let stamp = line.contains("-->") || line.starts_with('[');
                doc.run(line, if stamp { Tone::Keyword } else { Tone::Plain }, stamp, stamp);
            }
            _ => {
                if let Some((key, value)) = line.split_once(':') {
                    doc.run(key, Tone::Keyword, true, false);
                    doc.run(":", Tone::Dim, false, false);
                    doc.run(value, Tone::Plain, false, false);
                } else {
                    doc.run(line, Tone::Plain, false, false);
                }
            }
        }
        doc.para(block);
    }
    doc
}

fn grid(text: &str, separator: char) -> Option<(Table, Vec<Run>, String)> {
    let mut table = Table { align: Vec::new(), rows: Vec::new() };
    let mut data = String::new();
    let mut runs = Vec::new();
    for line in text.lines() {
        let mut row = Vec::new();
        if table.rows.len() >= 256 {
            return None;
        }
        if !table.rows.is_empty() {
            data.push('\n');
        }
        let mut chars = line.chars().peekable();
        loop {
            if row.len() >= 24 {
                return None;
            }
            if !row.is_empty() {
                data.push('\t');
            }
            let start = data.len() as u32;
            if chars.next_if_eq(&'"').is_some() {
                loop {
                    let c = chars.next()?;
                    if c == '"' && chars.next_if_eq(&'"').is_none() {
                        break;
                    }
                    data.push(c);
                }
                if chars.peek().is_some_and(|&c| c != separator) {
                    return None;
                }
            } else {
                while let Some(c) = chars.next_if(|&c| c != separator) {
                    if c == '"' {
                        return None;
                    }
                    data.push(c);
                }
            }
            let at = runs.len() as u32;
            let end = data.len() as u32;
            runs.push(Run { start, end, tone: Tone::Plain, bold: table.rows.is_empty(), mono: false, strike: false });
            row.push(at..runs.len() as u32);
            if chars.next().is_none() {
                break;
            }
        }
        if table.rows.is_empty() && row.len() > 1 {
            table.align = vec![Alignment::Left; row.len()];
        }
        if row.len() != table.align.len() {
            return None;
        }
        table.rows.push(row);
    }
    (table.rows.len() > 1).then_some((table, runs, data))
}
