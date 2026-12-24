use super::*;
use crate::book::zipped::tests::{cover_size, mangled, tiny_png, value, zip_of};
use crate::Cover;
use std::io::Cursor;

fn encode64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for (i, chunk) in data.chunks(3).enumerate() {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for k in 0..4 {
            if k <= chunk.len() {
                out.push(T[((n >> (18 - 6 * k)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        if i % 19 == 18 {
            out.push('\n');
        }
    }
    out
}

fn fb2(body_paragraphs: usize, with_cover: bool) -> String {
    let png = tiny_png(6, 9);
    let coverpage = if with_cover { r##"<coverpage><image l:href="#cover.png"/></coverpage>"## } else { "" };
    let body = "<p>Очень длинный текст книги &amp; ещё.</p>\n".repeat(body_paragraphs);
    format!(
        r##"<?xml version="1.0" encoding="windows-1251"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
<description>
 <title-info>
  <genre>sf_humor</genre><genre>sf_fantasy</genre>
  <author><first-name>Терри</first-name><middle-name>Дэвид</middle-name><last-name>Пратчетт</last-name></author>
  <author><nickname>anon</nickname></author>
  <book-title>Санта-Хрякус</book-title>
  <annotation><p>Первый абзац.</p><p>Второй <emphasis>абзац</emphasis>.</p></annotation>
  <keywords>фэнтези, юмор</keywords>
  <date value="1996-01-01">1996</date>
  {coverpage}
  <lang>ru</lang>
  <translator><first-name>Николай</first-name><last-name>Берденников</last-name></translator>
  <sequence name="Плоский мир" number="20"/>
 </title-info>
 <document-info><program-used>FictionBook Editor 2.6</program-used></document-info>
 <publish-info><publisher>Эксмо</publisher><year>2009</year><isbn>978-5-699-34567-8</isbn></publish-info>
</description>
<body><section>{body}</section></body>
<binary id="other.jpg" content-type="image/jpeg">AAAA</binary>
<binary id="cover.png" content-type="image/png">{}</binary>
</FictionBook>"##,
        encode64(&png)
    )
}

fn cp1251(s: &str) -> Vec<u8> {
    encoding_rs::WINDOWS_1251.encode(s).0.into_owned()
}

#[test]
fn windows_1251_fb2_gives_metadata_and_the_cover_binary() {
    let f = read_stream(Cursor::new(cp1251(&fb2(50, true)))).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("Санта-Хрякус"));
    assert_eq!(value(&f, Field::Authors).as_deref(), Some("Терри Дэвид Пратчетт, anon"));
    assert_eq!(value(&f, Field::Translators).as_deref(), Some("Николай Берденников"));
    assert_eq!(value(&f, Field::Series).as_deref(), Some("Плоский мир #20"));
    assert_eq!(value(&f, Field::Publisher).as_deref(), Some("Эксмо"));
    assert_eq!(value(&f, Field::Published).as_deref(), Some("2009"));
    assert_eq!(value(&f, Field::Language).as_deref(), Some("ru"));
    assert_eq!(value(&f, Field::Genre).as_deref(), Some("sf_humor, sf_fantasy"));
    assert_eq!(value(&f, Field::Keywords).as_deref(), Some("фэнтези, юмор"));
    assert_eq!(value(&f, Field::Isbn).as_deref(), Some("978-5-699-34567-8"));
    assert_eq!(value(&f, Field::Description).as_deref(), Some("Первый абзац. Второй абзац."));
    assert_eq!(value(&f, Field::Producer).as_deref(), Some("FictionBook Editor 2.6"));
    assert_eq!(cover_size(&f), Some((6, 9)));
}

#[test]
fn fbz_and_utf8_files_go_through_the_file_entry_point() {
    let dir = std::env::temp_dir().join(format!("flit-fileinfo-fb2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let utf8 = fb2(5, true).replace("windows-1251", "utf-8");
    let plain = dir.join("book.fb2");
    std::fs::write(&plain, &utf8).unwrap();
    let f = read(&mut File::open(&plain).unwrap(), &plain, "fb2").unwrap();
    assert_eq!(value(&f, Field::Format).as_deref(), Some("FB2"));
    assert_eq!(value(&f, Field::Title).as_deref(), Some("Санта-Хрякус"));
    assert!(matches!(f.cover, Some(Cover::Encoded(_))));
    let zipped = dir.join("book.fbz");
    std::fs::write(&zipped, zip_of(&[("book.fb2", &cp1251(&fb2(5, true)))])).unwrap();
    let f = read(&mut File::open(&zipped).unwrap(), &zipped, "fbz").unwrap();
    assert_eq!(value(&f, Field::Format).as_deref(), Some("FBZ"));
    assert_eq!(cover_size(&f), Some((6, 9)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn long_markup_at_buffer_boundaries_keeps_the_fb2_and_fbz_cover() {
    let mut missing = Vec::new();
    let xml = fb2(0, true).replace("windows-1251", "utf-8");
    let (before, after) = xml.split_once("</section>").unwrap();
    for offset in [8167, 8168, 8180, 8191, 8192, 65524, 65536, 73716] {
        let padding = "x".repeat(offset - before.len() - "<p></p>".len());
        let book = format!("{before}<p>{padding}</p><!--{}--></section>{after}", "z".repeat(5000));
        let plain = read_stream(Cursor::new(book.as_bytes())).unwrap();
        let mut zip = Zipped::open(Cursor::new(zip_of(&[("book.fb2", book.as_bytes())]))).unwrap();
        let zipped = read_zipped(&mut zip).unwrap();
        for (format, found) in [("fb2", plain), ("fbz", zipped)] {
            if cover_size(&found) != Some((6, 9)) {
                missing.push((format, offset));
            }
        }
    }
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
fn oversized_unrelated_tags_do_not_end_the_cover_search() {
    let xml = fb2(0, true).replace("windows-1251", "utf-8");
    let book = xml.replace("</section>", &format!(r#"<p id="binary-{}">more</p></section>"#, "a".repeat(MAX_TAG)));
    let found = read_stream(Cursor::new(book.as_bytes())).unwrap();
    assert_eq!(cover_size(&found), Some((6, 9)));
}

#[test]
fn cover_search_ignores_binary_examples_inside_split_comments() {
    let markup = format!(r#"<!--{} > <binary id="photo">AAAA</binary> --><binary id="photo">aGk=</binary>"#, "x".repeat(5000));
    for capacity in [1, 2, 3, 7, 24, 8192] {
        let mut reader = BufReader::with_capacity(capacity, markup.as_bytes());
        assert_eq!(find_binary(&mut reader, "photo", UTF_8).as_deref(), Some(&b"hi"[..]), "{capacity}");
    }
}

#[test]
fn books_without_coverpage_skip_the_binaries() {
    let f = read_stream(Cursor::new(cp1251(&fb2(5, false)))).unwrap();
    assert!(f.cover.is_none());
    assert_eq!(value(&f, Field::Title).as_deref(), Some("Санта-Хрякус"));
}

#[test]
fn large_bodies_are_skipped_quickly() {
    let text = fb2(200_000, true);
    assert!(text.len() > 10 << 20);
    let started = std::time::Instant::now();
    let f = read_stream(Cursor::new(text.into_bytes())).unwrap();
    assert_eq!(cover_size(&f), Some((6, 9)));
    assert!(started.elapsed().as_secs() < 5);
}

#[test]
fn other_xml_and_damaged_files_never_panic() {
    assert!(read_stream(Cursor::new(b"<html><body/></html>".to_vec())).is_none());
    assert!(read_stream(Cursor::new(Vec::new())).is_none());
    assert!(crate::base64(b"!!").is_none());
    assert_eq!(crate::base64(b"aGk=").as_deref(), Some(&b"hi"[..]));
    let valid = cp1251(&fb2(3, true));
    mangled(&valid, |bytes| {
        let _ = read_stream(Cursor::new(bytes));
    });
}
