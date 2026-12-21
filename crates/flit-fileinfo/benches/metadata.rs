#[path = "../../../tools/measure/bench.rs"]
mod measure;
#[path = "../../../tools/measure/fixture.rs"]
mod fixture;

use criterion::{criterion_group, criterion_main, Criterion};
use fixture::Fixture;
use std::hint::black_box;
use std::io::{Cursor, Write};

fn epub() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let container = r#"<container><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
    let metadata = r#"<package version="3.0"><metadata><dc:title>Example</dc:title><dc:creator>Author</dc:creator><dc:language>en</dc:language></metadata><manifest><item id="page" href="page.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="page"/></spine></package>"#;
    for (name, data) in [("mimetype", "application/epub+zip"), ("META-INF/container.xml", container), ("book.opf", metadata), ("page.xhtml", "<html><body>Example</body></html>")] {
        zip.start_file(name, options).unwrap_or_else(measure::fail);
        zip.write_all(data.as_bytes()).unwrap_or_else(measure::fail);
    }
    zip.finish().unwrap_or_else(measure::fail).into_inner()
}

fn metadata(c: &mut Criterion) {
    let body = "<p>Example paragraph of text.</p>".repeat(4096);
    let fb2 = format!("<FictionBook><description><title-info><book-title>Example</book-title><lang>en</lang></title-info></description><body><section>{body}</section></body></FictionBook>");
    let fb2 = Fixture::new("book.fb2", fb2.as_bytes()).unwrap_or_else(measure::fail);
    let header = r##"<FictionBook xmlns:l="urn:link"><description><title-info><book-title>Example</book-title><coverpage><image l:href="#cover"/></coverpage></title-info></description><body><section>"##;
    let padding = " ".repeat(8167 - header.len());
    let comment = "c".repeat(5000);
    let book = format!(r#"{header}{padding}<!--{comment}-->{body}</section></body><binary id="cover" content-type="image/gif">R0lGODlhAQABAIAAAAAAAMDAwCwAAAAAAQABAAACAkQBADs=</binary></FictionBook>"#);
    let covered = Fixture::new("covered.fb2", book.as_bytes()).unwrap_or_else(measure::fail);
    let read_cover = || flit_fileinfo::read(black_box(&covered.0), 256).ok_or("fb2 cover").unwrap_or_else(measure::fail);
    assert!(read_cover().cover.is_some());
    measure::bench(c, "fileinfo_fb2_cover", read_cover);
    let epub = Fixture::new("book.epub", &epub()).unwrap_or_else(measure::fail);
    let exe = std::env::var_os("FLIT_BENCH_EXE").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::current_exe().unwrap_or_else(measure::fail));
    for (name, path) in [("fb2", &fb2.0), ("epub", &epub.0), ("executable", &exe)] {
        let read = || flit_fileinfo::read(black_box(path), 256).ok_or(name).unwrap_or_else(measure::fail);
        assert!(!read().groups.is_empty());
        measure::bench(c, &format!("fileinfo_{name}"), read);
    }
}

fn comic(c: &mut Criterion) {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for i in 0..2048 {
        zip.start_file(format!("Volume 2/Page {}.png", i * 7919 % 2048), options).unwrap_or_else(measure::fail);
    }
    let file = Fixture::new("comic.cbz", &zip.finish().unwrap_or_else(measure::fail).into_inner()).unwrap_or_else(measure::fail);
    measure::bench(c, "wave7_comic_2048", || flit_fileinfo::read(black_box(&file.0), 256).ok_or("comic").unwrap_or_else(measure::fail));
}

criterion_group!(fileinfo, comic, metadata);
criterion_main!(fileinfo);
