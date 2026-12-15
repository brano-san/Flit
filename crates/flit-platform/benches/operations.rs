#[path = "../../../tools/measure/bench.rs"]
mod measure;

use criterion::{criterion_group, criterion_main, Criterion};
use flit_core::provider::{Conflict, FileOp, OpCtl};
use flit_core::{FsError, FsPath, ListingBuilder, Meta};
use flit_platform::{conflicts, Fs};
use std::hint::black_box;

struct Files(bool);

impl Fs for Files {
    fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        unreachable!()
    }

    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }

    fn operation_meta(&self, _: &FsPath) -> Option<Meta> {
        self.0.then(Meta::default)
    }
}

struct First(usize);

impl Fs for First {
    fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        unreachable!()
    }

    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }

    fn operation_meta(&self, path: &FsPath) -> Option<Meta> {
        let index = std::str::from_utf8(path.file_name()).ok()?.parse::<usize>().ok()?;
        (index < self.0).then(Meta::default)
    }
}

fn sparse(c: &mut Criterion, source: &FsPath, dest: &FsPath, ctl: &OpCtl) {
    let items = (0..4096).map(|i| source.join(i.to_string().as_bytes())).collect();
    let op = FileOp::Copy { items, dest: dest.clone() };
    for matches in [65, 129, 513, 4096] {
        let name = format!("copy_prefix_{matches}_of_4096");
        let fs = First(matches);
        let run = || conflicts::collect(&fs, black_box(&op), ctl);
        if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
            let (rows, _, _, live, peak) = measure::allocations::sample(run);
            assert_eq!(rows.len(), matches);
            eprintln!("storage {name} {} {live} {peak}", rows.capacity());
        }
        measure::bench(c, &name, run);
    }
}

fn operations(c: &mut Criterion) {
    let source = FsPath::parse("/src").ok_or("source path").unwrap_or_else(measure::fail);
    let dest = FsPath::parse("/out").ok_or("destination path").unwrap_or_else(measure::fail);
    let items = (0..4096).map(|i| source.join(format!("report-{i}.txt").as_bytes())).collect();
    let op = FileOp::Copy { items, dest };
    let ctl = OpCtl::default();
    let rows = conflicts::collect(&Files(true), &op, &ctl);
    assert_eq!(rows.len(), 4096);
    measure::bench(c, "copy_conflicts_4096", || conflicts::collect(&Files(true), black_box(&op), &ctl));
    measure::bench(c, "copy_missing_4096", || conflicts::collect(&Files(false), black_box(&op), &ctl));
    let FileOp::Copy { items, dest } = &op else { unreachable!() };
    sparse(c, &source, dest, &ctl);
    measure::bench(c, "copy_clone_4096", || black_box(items).clone());
    measure::bench(c, "copy_join_4096", || black_box(items).iter().map(|source| dest.join(source.file_name())).collect::<Vec<_>>());
    let paths = || black_box(items).iter().rev().map(|source| (source.clone(), dest.join(source.file_name()))).collect::<Vec<_>>();
    measure::bench(c, "copy_paths_4096", paths);
    let pairs = paths();
    measure::bench(c, "copy_overlap_4096", || black_box(&pairs).iter().filter(|(source, target)| source.same(target) || target.is_inside(source)).count());
    c.bench_function("copy_rows_4096", |b| {
        b.iter_batched(
            paths,
            |mut pending| {
                let mut rows = Vec::new();
                while let Some((source, target)) = pending.pop() {
                    rows.push(Conflict { source, target, from: Meta::default(), to: Meta::default() });
                }
                rows
            },
            criterion::BatchSize::PerIteration,
        );
    });
}

criterion_group!(platform, operations);
criterion_main!(platform);
