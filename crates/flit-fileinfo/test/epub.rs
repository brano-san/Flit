use super::*;
use crate::book::zipped::tests::{cover_size, mangled, tiny_png, value, zip_of};
use std::io::Cursor;

const CONTAINER: &[u8] = br#"<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;

const EPUB3: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title id="t2">A Subtitle</dc:title>
  <dc:title id="t1">The Colour of Magic</dc:title>
  <meta refines="#t1" property="title-type">main</meta>
  <dc:creator id="c1">Terry Pratchett</dc:creator>
  <meta refines="#c1" property="role" scheme="marc:relators">aut</meta>
  <dc:creator id="c2">Ivan Translator</dc:creator>
  <meta refines="#c2" property="role" scheme="marc:relators">trl</meta>
  <dc:contributor id="c3">Josh Kirby</dc:contributor>
  <meta refines="#c3" property="role">ill</meta>
  <dc:publisher>Corgi</dc:publisher>
  <dc:date>1983-11-24T00:00:00Z</dc:date>
  <meta property="dcterms:modified">2020-01-02T03:04:05Z</meta>
  <dc:language>en</dc:language>
  <dc:subject>Fantasy</dc:subject>
  <dc:subject>Humour</dc:subject>
  <dc:identifier id="uid">urn:uuid:1234</dc:identifier>
  <dc:identifier>urn:isbn:9780552124751</dc:identifier>
  <dc:description>&lt;p&gt;Rincewind &amp;amp; Twoflower&lt;/p&gt;</dc:description>
  <dc:rights>All rights reserved</dc:rights>
  <meta property="belongs-to-collection" id="s1">Discworld</meta>
  <meta refines="#s1" property="collection-type">series</meta>
  <meta refines="#s1" property="group-position">1</meta>
 </metadata>
 <manifest>
  <item id="img" href="Images/Cover%20Art.png" media-type="image/png" properties="cover-image"/>
  <item id="p1" href="Text/p1.xhtml" media-type="application/xhtml+xml"/>
 </manifest>
 <spine><itemref idref="p1"/></spine>
</package>"##;

const EPUB2: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" xmlns:opf="http://www.idpf.org/2007/opf" version="2.0">
 <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>Mort</dc:title>
  <dc:creator opf:role="aut" opf:file-as="Pratchett, Terry">Terry Pratchett</dc:creator>
  <dc:contributor opf:role="trl">Someone Else</dc:contributor>
  <dc:contributor opf:role="bkp">calibre (5.0)</dc:contributor>
  <dc:date opf:event="publication">1987</dc:date>
  <dc:date opf:event="modification">2001-02-03</dc:date>
  <dc:identifier opf:scheme="ISBN">0-552-13106-9</dc:identifier>
  <dc:identifier opf:scheme="calibre">abc</dc:identifier>
  <dc:identifier opf:scheme="MOBI-ASIN">B00123</dc:identifier>
  <meta name="calibre:series" content="Discworld"/>
  <meta name="calibre:series_index" content="4.0"/>
  <meta name="cover" content="missing-id"/>
 </metadata>
 <manifest>
  <item id="cp" href="Text/cover.xhtml" media-type="application/xhtml+xml"/>
  <item id="i" href="Images/front.png" media-type="image/png"/>
 </manifest>
 <spine><itemref idref="cp"/></spine>
 <guide><reference type="cover" href="Text/cover.xhtml" title="Cover"/></guide>
</package>"#;

const COVER_PAGE: &[u8] = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body>&nbsp;<div><svg xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="../Images/front.png"/></svg></div></body></html>"#;

fn epub(opf: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
    let mut entries: Vec<(&str, &[u8])> = vec![("mimetype", b"application/epub+zip"), ("META-INF/container.xml", CONTAINER), ("OEBPS/content.opf", opf.as_bytes())];
    entries.extend_from_slice(extra);
    zip_of(&entries)
}

fn read_bytes(bytes: Vec<u8>) -> Option<Found> {
    let mut zip = Zipped::open(Cursor::new(bytes))?;
    read_from(&mut zip, false)
}

#[test]
fn epub3_metadata_refines_series_and_cover_image() {
    let png = tiny_png(3, 5);
    let fonts = br#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:EncryptionMethod Algorithm="http://www.idpf.org/2008/embedding"/><enc:CipherData><enc:CipherReference URI="OEBPS/Fonts/a.otf"/></enc:CipherData></enc:EncryptedData></encryption>"#;
    let f = read_bytes(epub(EPUB3, &[("OEBPS/Images/Cover Art.png", &png), ("META-INF/encryption.xml", fonts)])).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("The Colour of Magic"));
    assert_eq!(value(&f, Field::Authors).as_deref(), Some("Terry Pratchett"));
    assert_eq!(value(&f, Field::Translators).as_deref(), Some("Ivan Translator"));
    assert_eq!(value(&f, Field::Illustrators).as_deref(), Some("Josh Kirby"));
    assert_eq!(value(&f, Field::Series).as_deref(), Some("Discworld #1"));
    assert_eq!(value(&f, Field::Publisher).as_deref(), Some("Corgi"));
    assert_eq!(value(&f, Field::Published).as_deref(), Some("1983-11-24"));
    assert_eq!(value(&f, Field::Modified).as_deref(), Some("2020-01-02"));
    assert_eq!(value(&f, Field::Language).as_deref(), Some("en"));
    assert_eq!(value(&f, Field::Genre).as_deref(), Some("Fantasy, Humour"));
    assert_eq!(value(&f, Field::Isbn).as_deref(), Some("9780552124751"));
    assert_eq!(value(&f, Field::Identifier).as_deref(), Some("urn:uuid:1234"));
    assert_eq!(value(&f, Field::Description).as_deref(), Some("Rincewind & Twoflower"));
    assert_eq!(value(&f, Field::Rights).as_deref(), Some("All rights reserved"));
    assert_eq!(value(&f, Field::Format).as_deref(), Some("EPUB 3.0"));
    assert_eq!(value(&f, Field::Drm), None);
    assert_eq!(cover_size(&f), Some((3, 5)));
}

#[test]
fn epub2_calibre_series_roles_and_guide_cover_page() {
    let png = tiny_png(4, 2);
    let f = read_bytes(epub(EPUB2, &[("OEBPS/Text/cover.xhtml", COVER_PAGE), ("OEBPS/Images/front.png", &png)])).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("Mort"));
    assert_eq!(value(&f, Field::Translators).as_deref(), Some("Someone Else"));
    assert_eq!(value(&f, Field::Producer).as_deref(), Some("calibre (5.0)"));
    assert_eq!(value(&f, Field::Series).as_deref(), Some("Discworld #4"));
    assert_eq!(value(&f, Field::Published).as_deref(), Some("1987"));
    assert_eq!(value(&f, Field::Modified).as_deref(), Some("2001-02-03"));
    assert_eq!(value(&f, Field::Isbn).as_deref(), Some("0-552-13106-9"));
    assert_eq!(value(&f, Field::Identifier).as_deref(), Some("MOBI-ASIN: B00123"));
    assert_eq!(value(&f, Field::Format).as_deref(), Some("EPUB 2.0"));
    assert_eq!(cover_size(&f), Some((4, 2)));
}

#[test]
fn covers_fall_back_to_named_images_then_the_first_page() {
    let png = tiny_png(2, 2);
    let named = EPUB2.replace(r#"<guide><reference type="cover" href="Text/cover.xhtml" title="Cover"/></guide>"#, "").replace("Images/front.png", "Images/my-cover.png");
    let f = read_bytes(epub(&named, &[("OEBPS/Images/my-cover.png", &png)])).unwrap();
    assert_eq!(cover_size(&f), Some((2, 2)));
    let spine_only = EPUB2.replace(r#"<guide><reference type="cover" href="Text/cover.xhtml" title="Cover"/></guide>"#, "").replace(r#"id="i""#, r#"id="pic""#);
    let f = read_bytes(epub(&spine_only, &[("OEBPS/Text/cover.xhtml", COVER_PAGE), ("OEBPS/Images/front.png", &png)])).unwrap();
    assert_eq!(cover_size(&f), Some((2, 2)));
}

#[test]
fn books_without_cover_and_with_drm_still_report_metadata() {
    let f = read_bytes(epub(EPUB3, &[("META-INF/rights.xml", b"<adept:rights xmlns:adept=\"http://ns.adobe.com/adept\"/>")])).unwrap();
    assert!(f.cover.is_none());
    assert_eq!(value(&f, Field::Drm).as_deref(), Some("Adobe ADEPT"));
    let content = br#"<encryption><EncryptedData><EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/><CipherData><CipherReference URI="OEBPS/Text/p1.xhtml"/></CipherData></EncryptedData></encryption>"#;
    let f = read_bytes(epub(EPUB3, &[("META-INF/encryption.xml", content)])).unwrap();
    assert_eq!(value(&f, Field::Drm).as_deref(), Some("Encrypted"));
}

#[test]
fn missing_container_falls_back_to_any_opf() {
    let bytes = zip_of(&[("book/package.opf", EPUB3.as_bytes())]);
    let f = read_bytes(bytes).unwrap();
    assert_eq!(value(&f, Field::Title).as_deref(), Some("The Colour of Magic"));
}

#[test]
fn damaged_epubs_never_panic() {
    assert!(read_bytes(b"PK\x03\x04garbage".to_vec()).is_none());
    assert!(read_bytes(zip_of(&[("mimetype", b"application/epub+zip")])).is_none());
    let png = tiny_png(3, 5);
    let valid = epub(EPUB3, &[("OEBPS/Images/Cover Art.png", &png)]);
    mangled(&valid, |bytes| {
        let _ = read_bytes(bytes);
    });
}

#[test]
fn kobo_books_are_read_through_the_file_entry_point() {
    let dir = std::env::temp_dir().join(format!("flit-fileinfo-epub-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("book.kepub.epub");
    std::fs::write(&path, epub(EPUB3, &[])).unwrap();
    let f = read(&mut File::open(&path).unwrap(), &path).unwrap();
    assert_eq!(value(&f, Field::Format).as_deref(), Some("Kobo EPUB 3.0"));
    let _ = std::fs::remove_dir_all(&dir);
}

const NAV: &[u8] = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="landmarks"><ol><li><a href="p1.xhtml">Start</a></li></ol></nav><nav epub:type="toc"><ol><li><a href="p1.xhtml">Part One</a><ol><li><a href="p1.xhtml#a">The Beginning</a></li></ol></li><li><span>Part Two</span></li></ol></nav></body></html>"#;

fn text_of(bytes: Vec<u8>) -> Option<BookText> {
    text_from(&mut Zipped::open(Cursor::new(bytes))?)
}

#[test]
fn epub_text_has_the_table_of_contents_and_chapters_in_spine_order() {
    let opf = r#"<package version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>The Book</dc:title><dc:creator>Ann Author</dc:creator></metadata>
<manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="p2" href="p2.xhtml" media-type="application/xhtml+xml"/><item id="p1" href="Text/p1.xhtml" media-type="application/xhtml+xml"/><item id="notes" href="notes.xhtml" media-type="application/xhtml+xml"/></manifest>
<spine><itemref idref="nav"/><itemref idref="p1"/><itemref idref="p2"/><itemref idref="notes" linear="no"/></spine></package>"#;
    let p1 = "<html><head><title>x</title></head><BODY class=\"c\"><h1>Глава 1</h1><p>First words.</p></BODY></html>".as_bytes();
    let p2: &[u8] = b"<html><body><p>Second chapter.</p></body></html>";
    let book = text_of(epub(opf, &[("OEBPS/nav.xhtml", NAV), ("OEBPS/Text/p1.xhtml", p1), ("OEBPS/p2.xhtml", p2), ("OEBPS/notes.xhtml", b"<body>Notes</body>")])).unwrap();
    assert_eq!((book.title.as_str(), book.authors.as_str()), ("The Book", "Ann Author"));
    assert_eq!(book.contents, vec![(0, "Part One".to_owned()), (1, "The Beginning".to_owned()), (0, "Part Two".to_owned())]);
    assert_eq!(book.body, "<h1>Глава 1</h1><p>First words.</p><p>Second chapter.</p>");
    assert!(!book.truncated);
}

#[test]
fn epub2_contents_come_from_the_ncx_and_long_books_are_cut() {
    let opf = r#"<package version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Old</dc:title></metadata>
<manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="a" href="a.html" media-type="application/xhtml+xml"/><item id="b" href="b.html" media-type="application/xhtml+xml"/></manifest>
<spine toc="ncx"><itemref idref="a"/><itemref idref="b"/></spine></package>"#;
    let ncx: &[u8] = br#"<ncx><navMap><navPoint><navLabel><text> One </text></navLabel><navPoint><navLabel><text>One.A</text></navLabel></navPoint></navPoint><navPoint><navLabel><text>Two</text></navLabel></navPoint></navMap></ncx>"#;
    let long = format!("<body><p>{}</p></body>", "ж".repeat(40_000));
    let book = text_of(epub(opf, &[("OEBPS/toc.ncx", ncx), ("OEBPS/a.html", long.as_bytes()), ("OEBPS/b.html", b"<body>never</body>")])).unwrap();
    assert_eq!(book.contents, vec![(0, "One".to_owned()), (1, "One.A".to_owned()), (0, "Two".to_owned())]);
    assert!(book.truncated && book.body.len() <= BODY_BYTES && !book.body.contains("never"));
    let locked = text_of(epub(opf, &[("OEBPS/a.html", b"<body>secret</body>"), ("META-INF/rights.xml", b"<rights>adept</rights>")])).unwrap();
    assert!(locked.body.is_empty(), "encrypted chapters are not shown");
}
