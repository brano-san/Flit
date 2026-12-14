#[path = "../../../tools/measure/bench.rs"]
mod measure;
#[path = "../../../tools/measure/fixture.rs"]
mod fixture;

use criterion::{criterion_group, criterion_main, Criterion};
use fixture::Fixture;
use std::io::{Cursor, Write};
use std::hint::black_box;

fn headers(c: &mut Criterion) {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut tar = tar::Builder::new(Vec::new());
    let data = b"example";
    for i in 0..4096 {
        let name = format!("folder-{}/report-{i}.txt", i % 64);
        zip.start_file(&name, options).unwrap_or_else(measure::fail);
        zip.write_all(data).unwrap_or_else(measure::fail);
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, name, data.as_slice()).unwrap_or_else(measure::fail);
    }
    let zip = zip.finish().unwrap_or_else(measure::fail).into_inner();
    let tar = tar.into_inner().unwrap_or_else(measure::fail);
    for (ext, bytes) in [("zip", zip), ("tar", tar)] {
        let file = Fixture::new(&format!("headers.{ext}"), &bytes).unwrap_or_else(measure::fail);
        let read = || flit_archive::members(black_box(&file.0)).unwrap_or_else(measure::fail);
        assert_eq!(read().len(), 4096);
        measure::bench(c, &format!("members_{ext}_4096"), read);
    }
}

criterion_group!(archive, headers);
criterion_main!(archive);
