use criterion::{criterion_group, criterion_main, Criterion};
#[path = "search/synthetic.rs"]
mod synthetic;
use synthetic::{synthetic, NOW};
use flit_search::engine::Engine;
use flit_search::index::{IndexRecord, IndexSink, Order};
use flit_search::proto::{Sort, SortKey};
use flit_search::query::{parse, Clock};
use std::hint::black_box;
use std::time::{Duration, Instant};

fn failed(message: &str) -> ! {
    eprintln!("search benchmark: {message}");
    std::process::exit(1)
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
    let queries = ["r", "re", "rep", "repo", "repor", "report", "report-12", "докум", "img_00", "*.jpg", "file1*.txt", "ext:rs;h;cpp", "size:>32mb", "dm:2023", "report ext:pdf size:<1mb", "path:src", "regex:^img_\\d{3}5", ""];
    for key in [SortKey::Name, SortKey::Size] {
        for q in queries {
            let query = parse(q, clock).unwrap_or_else(|error| failed(&format!("invalid query {q:?}: {error}")));
            let sort = Sort { key, descending: false };
            g.bench_function(format!("{key:?}/{q}"), |b| {
                b.iter(|| {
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
