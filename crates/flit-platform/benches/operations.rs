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

use flit_platform::Job;
const QUEUE_POLL: std::time::Duration = std::time::Duration::from_millis(50);
#[path = "../src/path_queue.rs"]
mod path_queue;

fn reservations(c: &mut Criterion) {
    let queue = std::sync::Arc::new(path_queue::PathQueue::default());
    let job = Job::detached(flit_core::provider::Resolve::Replace);
    let dir = FsPath::parse("/work").ok_or("source").unwrap_or_else(measure::fail);
    let paths = |prefix| (0..1024).map(|i| dir.join(format!("{prefix}-{i}").as_bytes())).collect::<Vec<_>>();
    let first = FileOp::Delete(paths("a"));
    for overlap in [false, true] {
        let mut next = paths("b");
        if overlap {
            next.push(dir.join(b"a-1023").join(b"child"));
        }
        let second = FileOp::Delete(next);
        measure::bench(c, &format!("reserve_1024_overlap_{overlap}"), || {
            let (a, _) = queue.accept().reserve(&first, &job);
            let (b, blocked) = queue.accept().reserve(&second, &job);
            assert_eq!(blocked, overlap);
            if blocked {
                drop(a);
            }
            assert!(b.wait(&job));
        });
    }
}

struct Folder(Vec<String>);

impl Fs for Folder {
    fn read_dir(&self, _: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        for name in &self.0 {
            out.push(name.as_bytes(), Meta { size: 42, ..Meta::default() });
        }
        Ok(())
    }

    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        Some(true)
    }
}

fn tree(c: &mut Criterion) {
    let fs = Folder((0..100_000).map(|i| format!("Report-{i:08}-final.txt")).collect());
    let dir = FsPath::parse("/work").ok_or("source").unwrap_or_else(measure::fail);
    let items = [(0, b"tree".to_vec())];
    measure::bench(c, "tree_stats_100k", || {
        fs.dir_sizes(&dir, &items, &|| true, &|_, stats| {
            black_box(stats);
        })
    });
}

fn undo(c: &mut Criterion) {
    use flit_core::provider::Resolve;
    use flit_core::undo::Stamp;
    use flit_platform::{replay, Job};

    let dest = FsPath::parse(r"C:\target").ok_or("directory").unwrap_or_else(measure::fail);
    let source = FsPath::parse(r"C:\source").ok_or("directory").unwrap_or_else(measure::fail);
    let pairs: Vec<_> = (0..2048)
        .map(|i| {
            let name = format!("{i:05}.txt");
            (source.join(name.as_bytes()), dest.join(name.as_bytes()))
        })
        .collect();
    let fs = replay::FileSystem { stamp: |_| Ok((Stamp { size: 1, modified: 0, device: 1, file: 1, access: None }, false)), children: |_| Ok(Vec::new()), mounted: |_, same_device| Ok(!same_device) };
    for count in [0, 1024] {
        let prepare = || {
            let job = Job::detached(Resolve::Replace);
            for (i, (_, to)) in pairs.iter().take(count).enumerate() {
                job.replaced(to.clone(), Some(dest.join(format!("backup-{i}").as_bytes())));
            }
            (FileOp::MoveTo(pairs.clone()), pairs.clone(), job)
        };
        c.bench_function(&format!("wave7_replay_2048_replaced_{count}"), |b| {
            b.iter_batched(prepare, |(op, items, job)| replay::report(op, items, Some(fs), &job), criterion::BatchSize::LargeInput);
        });
    }
}

criterion_group!(platform, undo, operations, reservations, tree);
criterion_main!(platform);
