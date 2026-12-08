use super::*;
use crate::book::zipped::tests::{cover_size, mangled, tiny_png, value, zip_of};
use std::io::Cursor;

fn rels(fixed: &str) -> String {
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Type="{fixed}" Target="/FixedDocSeq.fdseq" Id="R0"/>
 <Relationship Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="/docProps/core.xml" Id="R1"/>
 <Relationship Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail" Target="/Metadata/thumb.png" Id="R2"/>
</Relationships>"#
    )
}

const SEQ: &[u8] = br#"<FixedDocumentSequence xmlns="http://schemas.microsoft.com/xps/2005/06"><DocumentReference Source="Documents/1/FixedDoc.fdoc"/><DocumentReference Source="/Documents/2/FixedDoc.fdoc"/></FixedDocumentSequence>"#;
const DOC1: &[u8] = br#"<FixedDocument xmlns="http://schemas.microsoft.com/xps/2005/06"><PageContent Source="Pages/1.fpage"/><PageContent Source="Pages/2.fpage"><PageContent.LinkTargets><LinkTarget Name="a"/></PageContent.LinkTargets></PageContent></FixedDocument>"#;
const DOC2: &[u8] = br#"<FixedDocument xmlns="http://schemas.microsoft.com/xps/2005/06"><PageContent Source="Pages/1.fpage"/></FixedDocument>"#;
const CORE: &[u8] = br#"<coreProperties xmlns="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/"><dc:title>Quarterly report</dc:title><dc:creator>Jane Doe</dc:creator><dc:subject>Finance</dc:subject><keywords>q1, money</keywords><dc:description>Numbers.</dc:description><dc:language>en-US</dc:language><dcterms:created>2011-03-04T05:06:07Z</dcterms:created><dcterms:modified>2012-01-01T00:00:00Z</dcterms:modified></coreProperties>"#;

fn package(fixed: &str, thumb: Option<&[u8]>) -> Vec<u8> {
    let rels = rels(fixed);
    let mut entries: Vec<(&str, &[u8])> = vec![("_rels/.rels", rels.as_bytes()), ("FixedDocSeq.fdseq", SEQ), ("Documents/1/FixedDoc.fdoc", DOC1), ("Documents/2/FixedDoc.fdoc", DOC2), ("docProps/core.xml", CORE)];
    if let Some(t) = thumb {
        entries.push(("Metadata/thumb.png", t));
    }
    zip_of(&entries)
}

fn read_bytes(bytes: Vec<u8>, open: bool) -> Option<Found> {
    read_from(&mut Zipped::open(Cursor::new(bytes))?, open)
}

#[test]
fn xps_core_properties_pages_and_thumbnail() {
    let thumb = tiny_png(8, 6);
    let f = read_bytes(package("http://schemas.microsoft.com/xps/2005/06/fixedrepresentation", Some(&thumb)), false).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("Quarterly report"));
    assert_eq!(value(&f, Field::Authors).as_deref(), Some("Jane Doe"));
    assert_eq!(value(&f, Field::Subject).as_deref(), Some("Finance"));
    assert_eq!(value(&f, Field::Keywords).as_deref(), Some("q1, money"));
    assert_eq!(value(&f, Field::Description).as_deref(), Some("Numbers."));
    assert_eq!(value(&f, Field::Language).as_deref(), Some("en-US"));
    assert_eq!(value(&f, Field::Created).as_deref(), Some("2011-03-04"));
    assert_eq!(value(&f, Field::Modified).as_deref(), Some("2012-01-01"));
    assert_eq!(value(&f, Field::Pages).as_deref(), Some("3"));
    assert_eq!(value(&f, Field::Format).as_deref(), Some("XPS"));
    assert_eq!(cover_size(&f), Some((8, 6)));
}

#[test]
fn openxps_without_thumbnail() {
    let f = read_bytes(package("http://schemas.openxps.org/oxps/v1.0/fixedrepresentation", None), true).unwrap();
    assert_eq!(value(&f, Field::Format).as_deref(), Some("OpenXPS"));
    assert!(f.cover.is_none());
}

#[test]
fn damaged_xps_never_panics() {
    assert!(read_bytes(zip_of(&[("_rels/.rels", b"<Relationships/>")]), false).is_none());
    let thumb = tiny_png(8, 6);
    let valid = package("http://schemas.microsoft.com/xps/2005/06/fixedrepresentation", Some(&thumb));
    mangled(&valid, |bytes| {
        let _ = read_bytes(bytes, false);
    });
}

const BARE_RELS: &[u8] = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Type="http://schemas.microsoft.com/xps/2005/06/fixedrepresentation" Target="/FixedDocSeq.fdseq" Id="R0"/></Relationships>"#;
const BARE_SEQ: &[u8] = br#"<FixedDocumentSequence xmlns="http://schemas.microsoft.com/xps/2005/06"><DocumentReference Source="/Documents/1/FixedDoc.fdoc"/></FixedDocumentSequence>"#;
const BARE_DOC: &[u8] = br#"<FixedDocument xmlns="http://schemas.microsoft.com/xps/2005/06"><PageContent Source="Pages/1.fpage"/><PageContent Source="Pages/2.fpage"/></FixedDocument>"#;

fn brush(source: &str, viewport: &str) -> String {
    format!(r#"<Path Data="M 0,0 L 10,0 10,10 Z"><Path.Fill><ImageBrush ImageSource="{source}" Viewbox="0,0,10,10" ViewboxUnits="Absolute" Viewport="{viewport}" ViewportUnits="Absolute"/></Path.Fill></Path>"#)
}

fn paged(page_attrs: &str, body: &str, extra: &[(&str, &[u8])]) -> Option<Found> {
    let page = format!(r#"<FixedPage xmlns="http://schemas.microsoft.com/xps/2005/06" {page_attrs}>{body}</FixedPage>"#);
    let mut entries: Vec<(&str, &[u8])> = vec![("_rels/.rels", BARE_RELS), ("FixedDocSeq.fdseq", BARE_SEQ), ("Documents/1/FixedDoc.fdoc", BARE_DOC), ("Documents/1/Pages/1.fpage", page.as_bytes())];
    entries.extend_from_slice(extra);
    read_bytes(zip_of(&entries), false)
}

#[test]
fn page_size_is_named_when_it_matches_a_paper_format() {
    let size = |attrs: &str| value(&paged(attrs, "", &[]).unwrap(), Field::PageSize);
    assert_eq!(size(r#"Width="793.7" Height="1122.5""#).as_deref(), Some("A4 (210 × 297 mm)"));
    assert_eq!(size(r#"Width="1056" Height="816""#).as_deref(), Some("Letter (279.4 × 215.9 mm)"));
    assert_eq!(size(r#"Width="816" Height="1344""#).as_deref(), Some("Legal (215.9 × 355.6 mm)"));
    assert_eq!(size(r#"Width="377.95" Height="188.98""#).as_deref(), Some("100 × 50 mm"));
    assert_eq!(size(r#"Width="-5" Height="100""#), None);
    assert_eq!(size(r#"Width="NaN" Height="100""#), None);
}

#[test]
fn page_language_fills_in_when_core_properties_have_none() {
    let f = paged(r#"xml:lang="de-DE" Width="816" Height="1056""#, "", &[]).unwrap();
    assert_eq!(value(&f, Field::Language).as_deref(), Some("de-DE"));
    assert_eq!(value(&f, Field::Pages).as_deref(), Some("2"));
    let thumb = tiny_png(8, 6);
    let f = read_bytes(package("http://schemas.microsoft.com/xps/2005/06/fixedrepresentation", Some(&thumb)), false).unwrap();
    assert_eq!(value(&f, Field::Language).as_deref(), Some("en-US"));
}

#[test]
fn the_largest_page_image_becomes_the_cover_without_a_thumbnail() {
    let (big, small, other) = (tiny_png(7, 9), tiny_png(2, 2), tiny_png(5, 5));
    let body = [brush("../../../Resources/small.png", "0,0,50,50"), brush("/Resources/big.png", "40,40,736,976"), brush("other.png", "0,0,600,700")].concat();
    let f = paged(r#"Width="816" Height="1056""#, &body, &[("Resources/big.png", &big), ("Resources/small.png", &small), ("Documents/1/Pages/other.png", &other)]).unwrap();
    assert_eq!(cover_size(&f), Some((7, 9)));
    let body = [brush("/Resources/big.tif", "0,0,816,1056"), brush("other.png", "0,0,600,700")].concat();
    let f = paged(r#"Width="816" Height="1056""#, &body, &[("Resources/big.tif", &big), ("Documents/1/Pages/other.png", &other)]).unwrap();
    assert_eq!(cover_size(&f), Some((5, 5)));
}

#[test]
fn small_or_unusable_page_images_give_no_cover() {
    let small = tiny_png(2, 2);
    let body = [brush("/Resources/small.png", "0,0,300,300"), brush("{StaticResource x}", "0,0,816,1056"), brush("/Resources/missing.png", "0,0,816,1056"), brush("/Resources/small.png", "0,0,bad,1")].concat();
    let f = paged(r#"Width="816" Height="1056""#, &body, &[("Resources/small.png", &small)]).unwrap();
    assert!(f.cover.is_none());
    let f = paged("", &brush("/Resources/small.png", "0,0,816,1056"), &[("Resources/small.png", &small)]).unwrap();
    assert!(f.cover.is_none());
    let big = tiny_png(3, 3);
    let valid = zip_of(&[
        ("_rels/.rels", BARE_RELS),
        ("FixedDocSeq.fdseq", BARE_SEQ),
        ("Documents/1/FixedDoc.fdoc", BARE_DOC),
        ("Documents/1/Pages/1.fpage", format!(r#"<FixedPage Width="816" Height="1056" xml:lang="en">{}</FixedPage>"#, brush("/r.png", "0,0,816,1056")).as_bytes()),
        ("r.png", &big),
    ]);
    mangled(&valid, |bytes| {
        let _ = read_bytes(bytes, false);
    });
}

#[test]
#[ignore]
fn fixture_from_env() {
    let dir = std::env::var("FLIT_FILEINFO_FIXTURES").unwrap();
    let path = std::path::Path::new(&dir).join("documents").join("preview.xps");
    let info = crate::read(&path, 256).unwrap();
    for g in &info.groups {
        for (l, v) in &g.rows {
            println!("{l:?} = {v}");
        }
    }
    println!("cover: {:?}", info.cover.as_ref().map(|c| (c.width, c.height)));
    assert!(info.cover.is_some());
}
