use super::*;
use crate::tidy;
use std::io::{Cursor, Write};

pub(crate) fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in entries {
        let method = if picture::sniff(data).is_some() { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
        z.start_file(*name, zip::write::SimpleFileOptions::default().compression_method(method)).unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap().into_inner()
}

pub(crate) fn tiny_png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    let mut writer = e.write_header().unwrap();
    writer.write_image_data(&vec![90u8; (w * h * 3) as usize]).unwrap();
    writer.finish().unwrap();
    out
}

pub(crate) fn rows(found: &Found) -> Vec<(Field, String)> {
    found
        .groups
        .iter()
        .flat_map(|g| &g.rows)
        .filter_map(|(l, v)| match l {
            crate::Label::Field(f) => Some((*f, v.clone())),
            crate::Label::Text(_) => None,
        })
        .collect()
}

pub(crate) fn value(found: &Found, field: Field) -> Option<String> {
    rows(found).into_iter().find(|(f, _)| *f == field).map(|(_, v)| v)
}

pub(crate) fn cover_size(found: &Found) -> Option<(u32, u32)> {
    match &found.cover {
        Some(Cover::Encoded(b)) => picture::decode(b, 512).map(|p| (p.width, p.height)),
        _ => None,
    }
}

pub(crate) fn mangled(valid: &[u8], mut each: impl FnMut(Vec<u8>)) {
    let n = valid.len();
    for k in 0..24 {
        each(valid.get(..n * k / 24).unwrap_or(&[]).to_vec());
    }
    let mut seed = 0x2545_F491u32;
    for _ in 0..160 {
        let mut v = valid.to_vec();
        for _ in 0..4 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            if let Some(b) = v.get_mut(seed as usize % n.max(1)) {
                *b ^= (seed >> 8) as u8 | 1;
            }
        }
        each(v);
    }
}

#[test]
fn hrefs_resolve_against_the_referring_part() {
    assert_eq!(resolve("OEBPS/content.opf", "Images/My%20Cover.jpg").as_deref(), Some("OEBPS/Images/My Cover.jpg"));
    assert_eq!(resolve("OEBPS/Text/c.xhtml", "../Images/c.jpg#x").as_deref(), Some("OEBPS/Images/c.jpg"));
    assert_eq!(resolve("a/b.xml", "/docProps/core.xml").as_deref(), Some("docProps/core.xml"));
    assert_eq!(resolve("", "../../../x.png").as_deref(), Some("x.png"));
    assert_eq!(resolve("a.opf", "http://example.com/c.jpg"), None);
    assert_eq!(resolve("a.opf", "#frag"), None);
    assert_eq!(rels_of(""), "_rels/.rels");
    assert_eq!(rels_of("/fb3/description.xml"), "fb3/_rels/description.xml.rels");
}

#[test]
fn dates_numbers_and_markup_are_normalized() {
    assert_eq!(date("2012-05-03T10:00:00+00:00"), "2012-05-03");
    assert_eq!(date(" 2012-05 "), "2012-05");
    assert_eq!(date("2012"), "2012");
    assert_eq!(date("0101-01-01T00:00:00+00:00"), "");
    assert_eq!(date("March 2001"), "March 2001");
    assert_eq!(number("2.0"), "2");
    assert_eq!(number("1.5"), "1.5");
    assert_eq!(series("Discworld", Some("4.00")), "Discworld #4");
    assert_eq!(series("Discworld", None), "Discworld");
    assert_eq!(tidy(&strip_markup("<p>Tom &amp;amp; <i>Je</i>rry</p><p>run&nbsp;&#x41;</p>")), "Tom &amp; Jerry run A");
    assert_eq!(unescape("a &lt; b &bogus; &#0; &"), "a < b &bogus; &#0; &");
}

#[test]
fn xml_trees_decode_declared_encodings_and_survive_junk() {
    let (cp, _, _) = encoding_rs::WINDOWS_1251.encode("<?xml version=\"1.0\" encoding=\"windows-1251\"?><a x=\"Привет &amp; мир\"><b>Тест</b> &mdash; <c/></a>");
    let tree = parse(&cp).unwrap();
    assert_eq!(tree.attr("x"), Some("Привет & мир"));
    assert_eq!(tidy(&tree.text()), "Тест —");
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend("<r><t>héllo</t></r>".encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(parse(&utf16).unwrap().child("t").unwrap().text(), "héllo");
    assert!(parse(b"<unclosed><x>text").is_some());
    assert!(parse(b"").is_none());
    let deep = "<a>".repeat(10_000);
    assert!(parse(deep.as_bytes()).is_some());
}

#[test]
fn oversized_and_bomb_entries_are_refused() {
    let zeros = vec![0u8; 4 << 20];
    let bytes = zip_of(&[("zeros.xml", &zeros), ("small.txt", b"hello")]);
    let mut zip = Zipped::open(Cursor::new(bytes)).unwrap();
    assert!(zip.read("zeros.xml", MAX_ENTRY_BYTES).is_none());
    assert_eq!(zip.read("SMALL.TXT", 100).as_deref(), Some(&b"hello"[..]));
    assert!(zip.read("small.txt", 4).is_none());
    assert!(zip.read("missing", 100).is_none());
}

#[test]
#[ignore]
fn sample_from_env() {
    let path = std::env::var("FLIT_FILEINFO_SAMPLE").unwrap();
    let started = std::time::Instant::now();
    let info = crate::read(std::path::Path::new(&path), 256);
    let elapsed = started.elapsed();
    match info {
        Some(info) => {
            for g in &info.groups {
                for (l, v) in &g.rows {
                    println!("{l:?} = {v}");
                }
            }
            println!("cover: {:?}", info.cover.as_ref().map(|c| (c.width, c.height)));
        }
        None => println!("nothing"),
    }
    println!("took {elapsed:?}");
}
