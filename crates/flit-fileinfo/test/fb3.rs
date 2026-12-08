use super::*;
use crate::book::zipped::tests::{cover_size, mangled, tiny_png, value, zip_of};
use std::io::Cursor;

const RELS: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="rId0" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" Target="covers/thumb.png"/>
 <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="/meta/core.xml"/>
 <Relationship Id="rId2" Type="http://www.fictionbook.org/FictionBook3/relationships/Book" Target="/fb3/description.xml"/>
</Relationships>"#;

const DESCRIPTION_RELS: &[u8] = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Id="c" Type="http://www.fictionbook.org/FictionBook3/relationships/cover" Target="img/cover.png"/>
</Relationships>"#;

const DESCRIPTION: &[u8] = r#"<?xml version="1.0" encoding="UTF-8"?>
<fb3-description xmlns="http://www.fictionbook.org/FictionBook3/description" id="x" version="1.0">
 <title><main>Вор времени</main><sub>Роман</sub></title>
 <sequence number="26"><title><main>Плоский мир</main></title></sequence>
 <fb3-relations>
  <subject link="author" id="a1"><title><main>Терри Пратчетт</main></title><first-name>Терри</first-name><last-name>Пратчетт</last-name></subject>
  <subject link="translator" id="t1"><title><main>Н. Берденников</main></title></subject>
  <subject link="publisher" id="p1"><title><main>Эксмо</main></title></subject>
 </fb3-relations>
 <fb3-classification><subject>Юмористическое фэнтези</subject></fb3-classification>
 <lang>ru</lang>
 <written><lang>en</lang><date value="2001-05-01">2001</date></written>
 <document-info created="2015-01-01T00:00:00" updated="2016-02-03T10:00:00" program-used="Writer 1.0"/>
 <paper-publish-info title="Вор времени" year="2008" isbn="978-5-699-12345-6"/>
 <annotation><p>Время <strong>остановилось</strong>.</p></annotation>
</fb3-description>"#
    .as_bytes();

const CORE: &[u8] = br#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Core Title</dc:title><dc:creator>Core Author</dc:creator></cp:coreProperties>"#;

fn read_bytes(bytes: Vec<u8>) -> Option<Found> {
    read_from(&mut Zipped::open(Cursor::new(bytes))?)
}

#[test]
fn description_relations_and_cover_relationship() {
    let cover = tiny_png(5, 7);
    let thumb = tiny_png(1, 1);
    let f = read_bytes(zip_of(&[("_rels/.rels", RELS), ("fb3/description.xml", DESCRIPTION), ("fb3/_rels/description.xml.rels", DESCRIPTION_RELS), ("fb3/img/cover.png", &cover), ("covers/thumb.png", &thumb), ("meta/core.xml", CORE)])).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("Вор времени"));
    assert_eq!(value(&f, Field::Authors).as_deref(), Some("Терри Пратчетт"));
    assert_eq!(value(&f, Field::Translators).as_deref(), Some("Н. Берденников"));
    assert_eq!(value(&f, Field::Publisher).as_deref(), Some("Эксмо"));
    assert_eq!(value(&f, Field::Series).as_deref(), Some("Плоский мир #26"));
    assert_eq!(value(&f, Field::Published).as_deref(), Some("2008"));
    assert_eq!(value(&f, Field::Modified).as_deref(), Some("2016-02-03"));
    assert_eq!(value(&f, Field::Language).as_deref(), Some("ru"));
    assert_eq!(value(&f, Field::Genre).as_deref(), Some("Юмористическое фэнтези"));
    assert_eq!(value(&f, Field::Isbn).as_deref(), Some("978-5-699-12345-6"));
    assert_eq!(value(&f, Field::Description).as_deref(), Some("Время остановилось."));
    assert_eq!(value(&f, Field::Producer).as_deref(), Some("Writer 1.0"));
    assert_eq!(value(&f, Field::Format).as_deref(), Some("FB3"));
    assert_eq!(cover_size(&f), Some((5, 7)));
}

#[test]
fn core_properties_and_thumbnail_are_the_fallback() {
    let thumb = tiny_png(2, 3);
    let f = read_bytes(zip_of(&[("_rels/.rels", RELS), ("covers/thumb.png", &thumb), ("meta/core.xml", CORE)])).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("Core Title"));
    assert_eq!(value(&f, Field::Authors).as_deref(), Some("Core Author"));
    assert_eq!(cover_size(&f), Some((2, 3)));
    let f = read_bytes(zip_of(&[("_rels/.rels", RELS), ("fb3/description.xml", DESCRIPTION)])).unwrap();
    assert!(f.cover.is_none());
}

#[test]
fn damaged_fb3_never_panics() {
    assert!(read_bytes(zip_of(&[("a.txt", b"x")])).is_none());
    let cover = tiny_png(5, 7);
    let valid = zip_of(&[("_rels/.rels", RELS), ("fb3/description.xml", DESCRIPTION), ("fb3/_rels/description.xml.rels", DESCRIPTION_RELS), ("fb3/img/cover.png", &cover)]);
    mangled(&valid, |bytes| {
        let _ = read_bytes(bytes);
    });
}
