#[path = "../../../tools/measure/bench.rs"]
mod measure;

use criterion::{criterion_group, criterion_main, Criterion};
use flit_core::provider::{FileOp, OpCtl};
use flit_core::{FsError, FsPath, ListingBuilder, Meta};
use flit_platform::{conflicts, Fs};
use std::hint::black_box;

struct Files;

impl Fs for Files {
    fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        unreachable!()
    }

    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }

    fn operation_meta(&self, _: &FsPath) -> Option<Meta> {
        Some(Meta::default())
    }
}

fn operations(c: &mut Criterion) {
    let source = FsPath::parse("/src").ok_or("source path").unwrap_or_else(measure::fail);
    let dest = FsPath::parse("/out").ok_or("destination path").unwrap_or_else(measure::fail);
    let items = (0..4096).map(|i| source.join(format!("report-{i}.txt").as_bytes())).collect();
    let op = FileOp::Copy { items, dest };
    let ctl = OpCtl::default();
    assert_eq!(conflicts::collect(&Files, &op, &ctl).len(), 4096);
    measure::bench(c, "copy_conflicts_4096", || conflicts::collect(&Files, black_box(&op), &ctl));
}

criterion_group!(platform, operations);
criterion_main!(platform);
