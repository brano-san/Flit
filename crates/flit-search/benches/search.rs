#[path = "../../../tools/measure/allocations.rs"]
mod allocations;

use criterion::{criterion_group, criterion_main, Criterion};
use flit_core::attr;
use flit_search::engine::Engine;
use flit_search::index::{IndexRecord, IndexSink, Order, VolumeIndex};
use flit_search::proto::{Sort, SortKey};
use flit_search::query::{parse, Clock};
use std::hint::black_box;
use std::time::{Duration, Instant};

const NOW: i64 = 133_700_000_000_000_000;

fn measure<T>(b: &mut criterion::Bencher<'_>, name: &str, mut operation: impl FnMut() -> T) {
    if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
        drop(black_box(operation()));
        let (calls, bytes) = allocations::count(&mut operation);
        eprintln!("allocations {name} {calls} {bytes}");
    }
    b.iter(operation);
}

fn failed(message: &str) -> ! {
    eprintln!("search benchmark: {message}");
    std::process::exit(1)
}

pub fn synthetic(n: usize) -> VolumeIndex {
    let mut seed = 0x2545F4914F6CDD1Du64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let exts = ["txt", "jpg", "png", "rs", "docx", "pdf", "mp4", "json", "dll", "exe", "h", "cpp", ""];
    let dir_names = ["src", "bin", "obj", "node_modules", "Documents", "Pictures", "build", "target", "packages", "Windows", "System32", "Program Files"];
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    v.upsert(&IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    let dirs = (n / 10).max(1);
    let mut name = String::new();
    for i in 0..n {
        let r = rnd();
        let id = 100 + i as u64;
        let is_dir = i < dirs;
        let parent = if i == 0 {
            5
        } else if is_dir {
            100 + (r % i as u64).max(i as u64 / 2)
        } else {
            100 + r % dirs as u64
        };
        name.clear();
        if is_dir {
            name.push_str(dir_names[(r >> 8) as usize % dir_names.len()]);
            name.push_str(&format!(" {}", r % 997));
        } else {
            let ext = exts[(r >> 20) as usize % exts.len()];
            match r >> 60 {
                0..=4 => name.push_str(&format!("file{}", r % 100_000)),
                5..=8 => name.push_str(&format!("IMG_{:04}", r % 10_000)),
                9..=11 => name.push_str(&format!("Документ {} (копия)", r % 5000)),
                _ => name.push_str(&format!("Report-{}-v{}_Final", r % 3000, i % 17)),
            }
            if !ext.is_empty() {
                name.push('.');
                name.push_str(ext);
            }
        }
        let size = if is_dir { 0 } else { (r >> 16) % (64 << 20) };
        let modified = NOW - ((r >> 24) % (3 * 365 * 86_400)) as i64 * 10_000_000;
        v.upsert(&IndexRecord { id, parent, name: name.as_bytes(), size, modified, attrs: if is_dir { attr::DIR } else { 0 } });
    }
    v.commit();
    v
}

fn bench_size(c: &mut Criterion, n: usize, label: &str) {
    let started = Instant::now();
    let v = synthetic(n);
    eprintln!("{label}: built {} entries in {:?}", v.live(), started.elapsed());
    let mut engine = Engine { volumes: vec![v], version: 1 };
    engine.build_order(Order::Size);
    let clock = Clock { now: NOW, utc_offset_min: 0 };
    let never = || false;
    let mut g = c.benchmark_group(label);
    let queries = ["r", "re", "rep", "repo", "repor", "report", "report-12", "докум", "img_00", "*.jpg", "file1*.txt", "file123*", "ext:rs;h;cpp", "size:>32mb", "dm:2023", "report ext:pdf size:<1mb", "path:src", "regex:^img_\\d{3}5", ""];
    for key in [SortKey::Name, SortKey::Size] {
        for q in queries {
            let query = parse(q, clock).unwrap_or_else(|error| failed(&format!("invalid query {q:?}: {error}")));
            let sort = Sort { key, descending: false };
            g.bench_function(format!("{key:?}/{q}"), |b| {
                measure(b, &format!("{label}/{key:?}/{q}"), || {
                    let mut rs = engine.search(black_box(&query), sort, &never).unwrap_or_else(|| failed("search unexpectedly cancelled"));
                    black_box(engine.rows(&mut rs, 0, 64));
                })
            });
        }
    }
    g.finish();
}

fn bench_maintenance(c: &mut Criterion) {
    let mut v = synthetic(1_000_000);
    for order in [Order::Size, Order::Modified] {
        v.build_order(order);
    }
    let mut g = c.benchmark_group("index_1m");
    let mut working = v.clone();
    for (label, position) in [("first", 0), ("middle", v.live() / 2), ("last", v.live() - 1)] {
        let i = v.perms[Order::Name as usize][position];
        let k = i as usize;
        let mut record = IndexRecord { id: v.ids[k], parent: v.parent_id(i), name: v.name(i), size: v.sizes[k], modified: v.modified[k], attrs: v.attrs[k] };
        let name = format!("commit_modify_{label}");
        g.bench_function(&name, |b| {
            measure(b, &name, || {
                record.modified ^= 1;
                working.upsert(&record);
                black_box(working.commit())
            });
        });
        if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
            let ranks = |volume: &VolumeIndex| [Order::Name, Order::Size, Order::Modified].map(|order| volume.ranks[order as usize][k]);
            eprintln!("ranks {name} {:?} -> {:?}", ranks(&v), ranks(&working));
        }
    }
    g.bench_function("commit_hundred_updates", |b| {
        let mut tick = 0;
        measure(b, "commit_hundred_updates", || {
            tick ^= 1;
            for k in (100_100..1_000_000).step_by(9000) {
                let i = k as u32;
                working.upsert(&IndexRecord { id: v.ids[k], parent: v.parent_id(i), name: v.name(i), size: v.sizes[k], modified: v.modified[k] ^ tick, attrs: v.attrs[k] });
            }
            black_box(working.commit())
        });
    });
    working.clone_from(&v);
    let mut next = 50_000_000u64;
    g.bench_function("commit_one_new_file", |b| {
        b.iter(|| {
            next += 1;
            working.upsert(&IndexRecord { id: next, parent: 100 + next % 1000, name: b"Fresh.txt", size: next, modified: NOW, attrs: 0 });
            black_box(working.commit());
        })
    });
    working.clone_from(&v);
    next = 50_000_000;
    g.bench_function("commit_hundred_renames", |b| {
        b.iter(|| {
            next += 1;
            for k in 0..100u64 {
                let id = 200_000 + (next * 7919 + k * 104_729) % 700_000;
                let name = format!("renamed {next} {k}.txt");
                working.upsert(&IndexRecord { id, parent: 100 + id % 1000, name: name.as_bytes(), size: k, modified: NOW, attrs: 0 });
            }
            black_box(working.commit());
        })
    });
    drop(working);
    let mut bytes = Vec::new();
    flit_search::snapshot::save(&v, Default::default(), &mut bytes);
    g.bench_function("snapshot_save", |b| b.iter(|| flit_search::snapshot::save(black_box(&v), Default::default(), &mut bytes)));
    g.sample_size(10).measurement_time(Duration::from_secs(8));
    g.bench_function("snapshot_load", |b| b.iter(|| black_box(flit_search::snapshot::load(black_box(&bytes)).unwrap_or_else(|error| failed(&error)))));
    g.finish();
}

fn benches(c: &mut Criterion) {
    bench_maintenance(c);
    bench_size(c, 1_000_000, "search_1m");
    if std::env::var_os("FLIT_BENCH_10M").is_some() {
        bench_size(c, 10_000_000, "search_10m");
    }
}

criterion_group! {
    name = search;
    config = Criterion::default().sample_size(20).measurement_time(Duration::from_secs(4));
    targets = benches
}
criterion_main!(search);
