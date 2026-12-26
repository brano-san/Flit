#[path = "../../../tools/measure/allocations.rs"]
mod allocations;
#[path = "search/synthetic.rs"]
mod synthetic;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use flit_core::attr;
use synthetic::{synthetic, NOW};
use flit_search::engine::Engine;
use flit_search::index::{IndexRecord, IndexSink, Order, VolumeIndex};
use flit_search::proto::{Message, Sort, SortKey};
use flit_search::query::{parse, Clock};
use flit_search::session::{Session, SharedIndex};
use std::hint::black_box;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn measure<T>(b: &mut criterion::Bencher<'_>, name: &str, mut operation: impl FnMut() -> T) {
    if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
        drop(black_box(operation()));
        let (_, calls, bytes, _, peak) = allocations::sample(&mut operation);
        eprintln!("allocations {name} {calls} {bytes} peak={peak}");
    }
    b.iter(operation);
}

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
    engine.build_order(Order::Modified);
    let clock = Clock { now: NOW, utc_offset_min: 0 };
    let never = || false;
    let mut g = c.benchmark_group(label);
    let queries = ["r", "re", "rep", "repo", "repor", "report", "report-12", "докум", "img_00", "*.jpg", "file1*.txt", "file123*", "ext:rs;h;cpp", "size:>32mb", "dm:2023", "report ext:pdf size:<1mb", "path:src", "regex:^img_\\d{3}5", ""];
    for key in [SortKey::Name, SortKey::Size, SortKey::Modified] {
        let cases = if key == SortKey::Modified { &["", "dm:2023", "report"][..] } else { &queries[..] };
        for &q in cases.iter().chain(["file*"].iter()) {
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
    for (name, text) in [("all", ""), ("matches", "report")] {
        let query = parse(text, clock).unwrap_or_else(|error| failed(&format!("invalid query {text:?}: {error}")));
        let sort = Sort { key: SortKey::Size, descending: false };
        let mut result = None;
        let mut results = || engine.search(&query, sort, &never).unwrap_or_else(|| failed("summary search cancelled"));
        let folders = format!("folders_{name}");
        g.bench_function(&folders, |b| {
            let rs = result.get_or_insert_with(&mut results);
            measure(b, &folders, || engine.result_folders(black_box(rs), &never).unwrap_or_else(|| failed("folder counts cancelled")));
        });
        let facets = format!("facets_{name}");
        g.bench_function(&facets, |b| {
            let rs = result.get_or_insert_with(&mut results);
            measure(b, &facets, || engine.result_facets(black_box(rs), 0, &never).unwrap_or_else(|| failed("facets cancelled")));
        });
    }
    g.finish();
    let shared = SharedIndex::new();
    *shared.write() = engine;
    for refresh in [false, true] {
        let name = if refresh { "refresh" } else { "repeat" };
        let label = format!("{label}/session_facets_{name}");
        let latest = Arc::new(AtomicU64::new(1));
        let mut session = Session::new(shared.clone(), || 0).with_facets(latest.clone());
        let mut ready = false;
        c.bench_function(&label, |b| {
            if !ready {
                let query = Message::Query { gen: 1, text: String::new(), sort: Sort { key: SortKey::Name, descending: false }, conditions: Vec::new(), paths: Default::default() };
                session.handle(query, &latest, &mut drop);
                if refresh && std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
                    let (_, _, _, retained, _) = allocations::sample(|| session.handle(Message::GetFacets { gen: 1, open: true }, &latest, &mut drop));
                    shared.write().version += 1;
                    let (_, calls, bytes, delta, _) = allocations::sample(|| session.handle(Message::GetRows { gen: 1, from: 0, to: 0 }, &latest, &mut drop));
                    eprintln!("facet cache {label} retained={retained} refresh_calls={calls} refresh_bytes={bytes} refresh_delta={delta}");
                }
            }
            let mut request = |changed| {
                if changed {
                    shared.write().version += 1;
                    session.handle(Message::GetRows { gen: 1, from: 0, to: 64 }, &latest, &mut drop);
                }
                let mut result = None;
                session.handle(Message::GetFacets { gen: 1, open: true }, &latest, &mut |m| result = Some(m));
                let Some(Message::Facets { counts, .. }) = result else { failed("missing facets") };
                counts
            };
            if !ready {
                let expected = request(false);
                assert_eq!(request(refresh), expected);
                ready = true;
            }
            measure(b, &label, || request(refresh));
        });
    }
    if n == 10_000_000 {
        bench_moves(c, &shared.read().volumes[0], "index_10m");
    }
}

fn bench_compaction(c: &mut Criterion) {
    const LIVE: usize = 100_000;
    const CHURNED: u64 = 1_000_000;
    let shared = SharedIndex::new();
    let ((), _, _, grown, _) = allocations::sample(|| {
        let mut v = synthetic(LIVE);
        let first = 1 << 40;
        let parent = v.parent_id(v.len() as u32 - 1);
        for start in (first..first + CHURNED).step_by(10_000) {
            let ids = start..start + 10_000;
            for id in ids.clone() {
                v.upsert(&IndexRecord { id, parent, name: format!("report-{id}.tmp").as_bytes(), size: id, modified: 0, attrs: 0 });
            }
            v.commit();
            ids.for_each(|id| v.remove(id));
            v.commit();
        }
        shared.write().volumes.push(v);
    });
    let search = |c: &mut Criterion, name: &str| {
        let engine = shared.read();
        let query = parse("report ext:pdf", Clock { now: NOW, utc_offset_min: 0 }).unwrap_or_else(|_| failed("invalid query"));
        c.bench_function(name, |b| b.iter(|| engine.search(black_box(&query), Sort { key: SortKey::Name, descending: false }, &|| false)));
    };
    let slots = shared.read().volumes[0].len();
    search(c, "compaction/search_churned");
    let started = Instant::now();
    let (done, _, _, freed, peak) = allocations::sample(|| {
        let id = shared.read().volumes[0].id.clone();
        shared.compact(&id)
    });
    assert!(done);
    eprintln!("compaction: {slots} -> {} slots in {:?}, held before {grown} B, change {freed} B, peak above start {peak} B", shared.read().volumes[0].len(), started.elapsed());
    search(c, "compaction/search_compacted");
}

fn bench_moves(c: &mut Criterion, v: &VolumeIndex, label: &str) {
    for (name, block) in [("fixed_reorder_100", true), ("scattered_renames_100", false)] {
        let label = format!("{label}/{name}");
        let mut volume = None;
        c.bench_function(&label, |b| {
            let working = volume.get_or_insert_with(|| v.clone());
            let start = v.lookup((v.live() / 5) as u64).unwrap_or_else(|| failed("missing file")) as usize;
            let stride = if block { 1 } else { v.live() / 150 };
            let mut rename = |last, trace| {
                for k in 0..100 {
                    let i = start + k * stride;
                    let (prefix, size, modified) = if !block {
                        (if last { "Report-2" } else { "file3" }, v.sizes[i], v.modified[i])
                    } else if last {
                        ("\u{10ffff}", u64::MAX, i64::MAX)
                    } else {
                        ("!", 0, i64::MIN)
                    };
                    let name = format!("{prefix}{k:02}.txt");
                    working.upsert(&IndexRecord { id: v.ids[i], parent: if block { 101 } else { v.parent_id(i as u32) }, name: name.as_bytes(), size, modified, attrs: 0 });
                }
                assert!(working.commit());
                if trace {
                    for order in [Order::Name, Order::Size, Order::Modified] {
                        let ranks = &working.ranks[order as usize];
                        let positions = (0..100).map(|k| ranks[start + k * stride]);
                        eprintln!("ranks {label} {order:?} last={last} {:?}..={:?}", positions.clone().min(), positions.max());
                    }
                }
            };
            let mut trace = std::env::var_os("FLIT_BENCH_ALLOC").is_some();
            rename(true, false);
            rename(false, trace);
            measure(b, &label, || {
                rename(true, trace);
                trace = false;
                rename(false, false);
            });
        });
    }
}

#[derive(Default)]
struct WriteCount {
    calls: usize,
    bytes: usize,
}

impl std::io::Write for WriteCount {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.calls += 1;
        self.bytes += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn bench_maintenance(c: &mut Criterion) {
    c.bench_function("first_commit_1048576", |b| {
        let pending = synthetic::pending(1 << 20);
        if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
            let mut working = pending.clone();
            let (_, calls, bytes, _, peak) = allocations::sample(|| working.commit());
            eprintln!("allocations first_commit_1048576 {calls} {bytes} peak={peak}");
        }
        b.iter_batched_ref(|| pending.clone(), |working| black_box(working.commit()), BatchSize::PerIteration);
    });
    let mut v = synthetic(1_000_000);
    for order in [Order::Size, Order::Modified] {
        v.build_order(order);
    }
    let mut g = c.benchmark_group("index_1m");
    let mut working = v.clone();
    for (label, position) in [("first", 0), ("middle", v.live() / 2), ("last", v.live() - 1)] {
        let i = v.perms[Order::Name as usize][position];
        let k = i as usize;
        let mut record = IndexRecord { id: v.ids[k], parent: v.parent_id(i), name: v.name(i), size: v.sizes[k], modified: v.modified[k], attrs: v.attrs[k].bits() };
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
                working.upsert(&IndexRecord { id: v.ids[k], parent: v.parent_id(i), name: v.name(i), size: v.sizes[k], modified: v.modified[k] ^ tick, attrs: v.attrs[k].bits() });
            }
            black_box(working.commit())
        });
    });
    g.bench_function("metadata_path_order", |b| {
        let k = 500_000;
        let i = k as u32;
        let mut record = IndexRecord { id: v.ids[k], parent: v.parent_id(i), name: v.name(i), size: v.sizes[k], modified: working.modified[k], attrs: v.attrs[k].bits() };
        working.build_order(Order::Path);
        let rank = working.ranks[Order::Path as usize][k];
        measure(b, "metadata_path_order", || {
            record.modified ^= 1;
            working.upsert(&record);
            assert!(working.commit());
            working.build_order(Order::Path);
            assert_eq!(working.ranks[Order::Path as usize][k], rank);
        });
    });
    drop(working);
    g.bench_function("commit_one_new_file", |b| {
        b.iter_batched_ref(
            || v.clone(),
            |working| {
                working.upsert(&IndexRecord { id: 50_000_001, parent: 101, name: b"Fresh.txt", size: 50_000_001, modified: NOW, attrs: 0 });
                black_box(working.commit())
            },
            BatchSize::PerIteration,
        )
    });
    g.bench_function("commit_hundred_renames", |b| {
        b.iter_batched_ref(
            || v.clone(),
            |working| {
                for k in 0..100u64 {
                    let id = 200_000 + (k * 104_729) % 700_000;
                    let name = format!("renamed {k}.txt");
                    working.upsert(&IndexRecord { id, parent: 100 + id % 1000, name: name.as_bytes(), size: k, modified: NOW, attrs: 0 });
                }
                black_box(working.commit())
            },
            BatchSize::PerIteration,
        )
    });
    let mut bytes = Vec::new();
    flit_search::snapshot::try_save(&v, Default::default(), &mut bytes).unwrap_or_else(|_| failed("snapshot write failed"));
    if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
        let (_, calls, requested, _, peak) = allocations::sample(|| flit_search::snapshot::try_save(&v, Default::default(), &mut bytes).unwrap_or_else(|_| failed("snapshot write failed")));
        let writes = flit_search::snapshot::save_to(&v, Default::default(), WriteCount::default()).unwrap_or_else(|_| failed("snapshot write failed"));
        assert_eq!(writes.bytes, bytes.len());
        eprintln!("snapshot_save calls={calls} requested={requested} peak={peak} bytes={} writes={}", writes.bytes, writes.calls);
        let (loaded, calls, requested, _, peak) = allocations::sample(|| flit_search::snapshot::load(&bytes).unwrap_or_else(|error| failed(&error)));
        assert_eq!(loaded.0.live(), v.live());
        eprintln!("snapshot_load calls={calls} requested={requested} peak={peak}");
    }
    g.bench_function("snapshot_save", |b| b.iter(|| flit_search::snapshot::try_save(black_box(&v), Default::default(), &mut bytes).unwrap_or_else(|_| failed("snapshot write failed"))));
    g.sample_size(10).measurement_time(Duration::from_secs(8));
    g.bench_function("snapshot_load", |b| b.iter(|| black_box(flit_search::snapshot::load(black_box(&bytes)).unwrap_or_else(|error| failed(&error)))));
    g.finish();
    bench_moves(c, &v, "index_1m");
}

fn flat(n: u64) -> VolumeIndex {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    v.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
    for k in 0..n {
        let name = format!("file{k:05}.txt");
        v.upsert(&IndexRecord { id: k + 2, parent: 1, name: name.as_bytes(), size: k, modified: NOW, attrs: 0 });
    }
    v.commit();
    v
}

fn bench_flat(c: &mut Criterion) {
    let clock = Clock { now: NOW, utc_offset_min: 0 };
    let sort = Sort { key: SortKey::Name, descending: false };
    for n in [1, 100_000] {
        let engine = Engine { volumes: vec![flat(n)], version: 1 };
        for (text, count) in [(r"regex:^file\d{4}5", n / 10), (r"regex:^img_\d{3}5", 0)] {
            let query = parse(text, clock).unwrap_or_else(|error| failed(&error));
            let label = format!("flat_{n}/{text}");
            c.bench_function(&label, |b| {
                measure(b, &label, || {
                    let rs = engine.search(black_box(&query), sort, &|| false).unwrap_or_else(|| failed("cancelled"));
                    assert_eq!(rs.total, count);
                    black_box(rs)
                });
            });
        }
    }
    c.bench_function("rewrite_65536", |b| {
        let mut v = flat(65_536);
        for k in 0..65_536 {
            let name = format!("file{:05}.txt", 65_535 - k);
            v.upsert(&IndexRecord { id: k + 2, parent: 1, name: name.as_bytes(), size: k, modified: NOW, attrs: 0 });
        }
        if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
            v.clone().commit();
            let mut working = v.clone();
            let (calls, bytes) = allocations::count(|| working.commit());
            eprintln!("allocations rewrite_65536 {calls} {bytes}");
        }
        b.iter_batched_ref(|| v.clone(), |working| black_box(working.commit()), BatchSize::PerIteration);
    });
}

fn grouped(c: &mut Criterion) {
    let clock = Clock { now: NOW, utc_offset_min: 0 };
    for (name, text) in [("all", ""), ("wide", "e"), ("narrow", "report")] {
        c.bench_function(&format!("groups_200k_{name}"), |b| {
            let mut engine = Engine { volumes: vec![synthetic(200_000)], version: 1 };
            engine.build_order(Order::Path);
            let query = parse(text, clock).unwrap_or_else(|_| failed("invalid query"));
            let sort = Sort { key: SortKey::Path, descending: false };
            measure(b, name, || {
                let mut rs = engine.search(black_box(&query), sort, &|| false).unwrap_or_else(|| failed("search cancelled"));
                let groups = engine.groups(&mut rs).unwrap_or_else(|| failed("no groups"));
                assert!(groups.len() > 1);
                black_box(engine.rows(&mut rs, 0, 64));
                black_box(groups);
            });
        });
    }
}

fn bench_summary_edges(c: &mut Criterion) {
    let sort = Sort { key: SortKey::Name, descending: false };
    let clock = Clock { now: NOW, utc_offset_min: 0 };
    for n in [10_000, 40_000] {
        let label = format!("numbered_extensions/{n}");
        c.bench_function(&label, |b| {
            let names: Vec<_> = (0..n).map(|id| format!("part.{id:07}")).collect();
            measure(b, &label, || {
                let mut counts = flit_core::query_attrs::FacetCounts::default();
                for name in &names {
                    counts.add(name.as_bytes(), Default::default(), 0);
                }
                counts.finish()
            });
        });
    }
    let label = "numbered_extensions/engine_131072";
    c.bench_function(label, |b| {
        let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
        v.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
        for id in 0..131_072 {
            let name = format!("part.{id:07}");
            v.upsert(&IndexRecord { id: id + 2, parent: 1, name: name.as_bytes(), size: 0, modified: 0, attrs: 0 });
        }
        v.commit();
        let e = Engine { volumes: vec![v], version: 1 };
        let rs = e.search(&Default::default(), sort, &|| false).unwrap_or_else(|| failed("numbered search cancelled"));
        assert_eq!(rs.total, 131_072);
        measure(b, label, || e.result_facets(black_box(&rs), 0, &|| false).unwrap_or_else(|| failed("facets cancelled")));
    });
    let mut engine = None;
    for (text, count) in [("hita", 15_624), ("hit", 15_625)] {
        let label = format!("folder_threshold/{text}");
        c.bench_function(&label, |b| {
            let e = engine.get_or_insert_with(|| {
                let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
                v.upsert(&IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: attr::DIR });
                for id in 0..15_625 {
                    let dir = format!("folder{id:05}");
                    let name = if id == 15_624 { b"hitB" } else { b"hitA" };
                    v.upsert(&IndexRecord { id: id + 2, parent: 1, name: dir.as_bytes(), size: 0, modified: 0, attrs: attr::DIR });
                    v.upsert(&IndexRecord { id: id + 15_627, parent: id + 2, name, size: 0, modified: 0, attrs: 0 });
                }
                for id in 31_252..=1_000_001 {
                    v.upsert(&IndexRecord { id, parent: 1, name: b"other", size: 0, modified: 0, attrs: 0 });
                }
                v.commit();
                Engine { volumes: vec![v], version: 1 }
            });
            let q = parse(text, clock).unwrap_or_else(|error| failed(&error));
            let rs = e.search(&q, sort, &|| false).unwrap_or_else(|| failed("folder search cancelled"));
            assert_eq!(rs.total, count);
            measure(b, &label, || e.result_folders(black_box(&rs), &|| false).unwrap_or_else(|| failed("folders cancelled")));
        });
    }
}

fn snapshot_wait(shared: &SharedIndex) -> Duration {
    use std::sync::atomic::{AtomicBool, Ordering};
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let probe = scope.spawn(|| {
            let mut worst = Duration::ZERO;
            while !done.load(Ordering::Acquire) {
                let t = Instant::now();
                drop(shared.write());
                worst = worst.max(t.elapsed());
                std::thread::yield_now();
            }
            worst
        });
        flit_search::snapshot::save_shared_to(shared, "C:", Default::default(), || Ok(WriteCount::default())).unwrap_or_else(|_| failed("snapshot write failed"));
        done.store(true, Ordering::Release);
        probe.join().unwrap_or_else(|_| failed("writer failed"))
    })
}

fn bench_paging(c: &mut Criterion) {
    for volumes in [1, 4] {
        let mut engine = None;
        for page in ["first", "middle", "last"] {
            c.bench_function(&format!("deep_page_{volumes}_{page}"), |b| {
                let e = engine.get_or_insert_with(|| Engine { volumes: (0..volumes).map(|_| synthetic(1_200_000 / volumes)).collect(), version: 1 });
                let q = parse("!zzz", Clock { now: NOW, utc_offset_min: 0 }).unwrap_or_else(|_| failed("invalid query"));
                let sort = Sort { key: SortKey::Name, descending: false };
                b.iter_batched_ref(
                    || e.search(&q, sort, &|| false).unwrap_or_else(|| failed("search cancelled")),
                    |rs| {
                        let from = match page {
                            "first" => 0,
                            "middle" => rs.total / 2,
                            _ => rs.total - 64,
                        };
                        e.rows(rs, from, from + 64)
                    },
                    BatchSize::PerIteration,
                )
            });
        }
    }
}

fn benches(c: &mut Criterion) {
    c.bench_function("snapshot_writer_wait", |b| {
        let shared = SharedIndex::new();
        shared.write().volumes.push(synthetic(500_000));
        b.iter_custom(|n| (0..n).map(|_| snapshot_wait(&shared)).sum());
    });
    bench_compaction(c);
    bench_paging(c);
    bench_summary_edges(c);
    grouped(c);
    bench_flat(c);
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
