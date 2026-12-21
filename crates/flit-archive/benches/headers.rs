#[path = "../../../tools/measure/bench.rs"]
mod measure;
#[path = "../../../tools/measure/fixture.rs"]
mod fixture;
#[path = "../test/rar.rs"]
mod rar;

use criterion::{criterion_group, criterion_main, Criterion};
use fixture::Fixture;
use flit_core::archive::{ArchiveOp, Place};
use flit_core::provider::{FileOp, Resolve};
use flit_core::FsPath;
use flit_platform::Job;
use std::fs;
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
        let archive = path(&file.0);
        if ext == "zip" {
            measure::bench(c, "wave7_zip_index_4096", || {
                flit_archive::forget(&archive);
                flit_archive::preview(&archive).unwrap_or_else(measure::fail)
            });
            let folders: Vec<_> = (0..64).map(|i| archive.join(format!("folder-{i}").as_bytes())).collect();
            let mut next = 0;
            measure::bench(c, "wave7_zip_folder_4096", || {
                let mut accept = |_: &flit_core::ListingBuilder<'_>| true;
                let mut out = flit_core::ListingBuilder::new(flit_core::sort::CaseMode::Insensitive, &mut accept);
                flit_archive::read_dir(&folders[next], &mut out, 0).ok_or("folder").unwrap_or_else(measure::fail).unwrap_or_else(measure::fail);
                next = (next + 1) % folders.len();
                assert_eq!(out.listing.entries.len(), 64);
                black_box(out);
            });
        }
        let items = (0..512).map(|i| archive.join(format!("folder-{}", i % 64).as_bytes()).join(format!("report-{i}.txt").as_bytes())).collect();
        let op = FileOp::Copy { items, dest: path(&file.0.with_extension("out")) };
        let env = flit_archive::Env { utc_offset: 0, free_space: &|_| Some(0) };
        let job = Job::detached(Resolve::Replace);
        measure::bench(c, &format!("selection_{ext}_512_of_4096"), || {
            let result = flit_archive::file_op(black_box(&op), &job, &env).unwrap_or_else(|| measure::fail("selection"));
            assert_eq!(result.error.map(|e| e.code), Some(112));
        });
        let read = || flit_archive::members(black_box(&file.0)).unwrap_or_else(measure::fail);
        assert_eq!(read().len(), 4096);
        measure::bench(c, &format!("members_{ext}_4096"), read);
        let last = || flit_archive::read_member(&file.0, "folder-63/report-4095.txt", 1024).unwrap_or_else(measure::fail);
        assert_eq!(last(), data);
        measure::bench(c, &format!("last_{ext}_4096"), last);
    }
}

fn extraction(c: &mut Criterion) {
    let names = (0..64).map(|i| format!("entry-{i}")).collect::<Vec<_>>();
    let data = b"example".as_slice();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut tar = tar::Builder::new(Vec::new());
    for name in &names {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap_or_else(measure::fail);
        zip.write_all(data).unwrap_or_else(measure::fail);
        append(&mut tar, name, data);
    }
    let mut seven = sevenz_rust2::ArchiveWriter::new(Cursor::new(Vec::new())).unwrap_or_else(measure::fail);
    let entries = names.iter().map(|name| sevenz_rust2::ArchiveEntry::new_file(name)).collect();
    seven.push_archive_entries(entries, names.iter().map(|_| sevenz_rust2::SourceReader::from(data)).collect()).unwrap_or_else(measure::fail);
    let rar = rar::raw_rar(&names.iter().map(|name| (name.as_str(), data, false)).collect::<Vec<_>>());
    let zip = zip.finish().unwrap_or_else(measure::fail).into_inner();
    let tar = tar.into_inner().unwrap_or_else(measure::fail);
    let seven = seven.finish().unwrap_or_else(measure::fail).into_inner();
    for (ext, bytes) in [("zip", zip), ("tar", tar), ("7z", seven), ("rar", rar)] {
        let file = Fixture::new(&format!("batch.{ext}"), &bytes).unwrap_or_else(measure::fail);
        let members = || flit_archive::members(&file.0).unwrap_or_else(measure::fail);
        let last = || flit_archive::read_member(&file.0, "entry-63", 1024).unwrap_or_else(measure::fail);
        assert_eq!(members().len(), names.len());
        assert_eq!(last(), data);
        measure::bench(c, &format!("members_{ext}_64"), members);
        measure::bench(c, &format!("last_{ext}_64"), last);
        let archive = path(&file.0);
        let out = file.0.with_extension("out");
        let op = FileOp::Archive(ArchiveOp::Extract { archives: vec![archive], dest: Some(path(&out)), place: Place::Here });
        measure::bench(c, &format!("extract_{ext}_64"), || extract(&op, &out, 64));
    }
}

fn append(tar: &mut tar::Builder<Vec<u8>>, name: &str, data: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    tar.append_data(&mut header, name, data).unwrap_or_else(measure::fail);
}

fn path(p: &std::path::Path) -> FsPath {
    FsPath::parse(&p.to_string_lossy()).unwrap_or_else(|| measure::fail(p))
}

fn extract(op: &FileOp, out: &std::path::Path, count: usize) {
    fs::create_dir(out).unwrap_or_else(measure::fail);
    let env = flit_archive::Env { utc_offset: 0, free_space: &|_| Some(u64::MAX) };
    let result = flit_archive::file_op(op, &Job::detached(Resolve::Replace), &env).unwrap_or_else(|| measure::fail("archive operation"));
    fs::remove_dir_all(out).unwrap_or_else(measure::fail);
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(result.items.len(), count);
}

fn large_tar(c: &mut Criterion) {
    let mut tar = tar::Builder::new(Vec::new());
    append(&mut tar, "large", &vec![1; 8 << 20]);
    append(&mut tar, "end", b"last");
    let file = Fixture::new("large.tar", &tar.into_inner().unwrap_or_else(measure::fail)).unwrap_or_else(measure::fail);
    let archive = path(&file.0);
    measure::bench(c, "preview_tar_8m", || {
        flit_archive::forget(&archive);
        assert_eq!(flit_archive::preview(&archive).unwrap_or_else(measure::fail).rows.len(), 2);
    });
    let out = file.0.with_extension("out");
    let op = FileOp::Copy { items: vec![archive.join(b"end")], dest: path(&out) };
    measure::bench(c, "extract_last_tar_8m", || extract(&op, &out, 1));
}

criterion_group!(archive, headers, extraction, large_tar);
criterion_main!(archive);
