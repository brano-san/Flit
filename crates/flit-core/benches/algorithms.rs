mod measure {
    include!("../../../tools/measure/bench.rs");
    pub(super) use allocations::sample;
}
use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use flit_core::hash::FxHashSet;
use flit_core::input::{Event, Key, Mods};
use flit_core::listing::{ChangeKind, DirStats, Label};
use flit_core::tags::{FileKey, TagStore, Tagged, Tags, MAX_TAGS};
use flit_core::sort::{self, CaseMode, ViewSpec};
use flit_core::ui::{App, Effect, Persisted};
use flit_core::view::DirView;
use flit_core::{attr, DirChange, DirSnapshot, FsPath, ListingBuilder, Location, Meta, ProviderRequest};
use measure::bench;
use std::sync::Arc;
use std::time::Instant;

const DIR: Meta = Meta { attrs: attr::DIR, size: 0, modified: 0, created: 0 };

fn snapshot(path: FsPath, gen: u64, view: ViewSpec, fill: impl FnOnce(&mut ListingBuilder<'_>)) -> Arc<DirSnapshot> {
    let mut accept = |_: &ListingBuilder<'_>| true;
    let mut builder = ListingBuilder::new(CaseMode::Insensitive, &mut accept);
    fill(&mut builder);
    let mut order = Vec::new();
    sort::sort(&builder.listing, &builder.keys, view, &mut order);
    Arc::new(DirSnapshot { gen, path, listing: builder.listing, keys: builder.keys, order, view, done: true, error: None, elapsed: Default::default() })
}

fn tree_with(deep: bool, roots: usize, fill: impl Fn(&mut ListingBuilder<'_>)) -> App {
    let path = Location::parse(r"C:\bench").ok_or("location").unwrap_or_else(measure::fail);
    let now = Instant::now();
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    app.animations = false;
    assert!(app.run_action("view.layout.tree", now));
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, path, view, out, .. }, .. } = effect {
            out.publish(snapshot(path, gen, ViewSpec { tree: true, deep, ..view }, &fill));
        }
    }
    app.poll();
    app.drain_effects().for_each(drop);
    assert_eq!(app.tab().rows(), roots);
    app
}

fn tree(deep: bool, roots: usize, children: usize) -> App {
    tree_with(deep, roots, |builder| {
        for i in 0..roots {
            let root = format!("dir{i}");
            let known = Meta { attrs: attr::DIR | attr::SIZE_KNOWN, size: 42, ..DIR };
            builder.push(root.as_bytes(), known);
            for j in 0..children {
                builder.push_nested(format!("sub{j}").as_bytes(), known, 0, root.as_bytes());
                builder.push_nested(b"file.txt", Meta::default(), 0, format!(r"{root}\sub{j}").as_bytes());
            }
        }
    })
}

fn unrelated_branch(depth: usize) -> App {
    let mut app = tree_with(true, 3, |builder| {
        for name in [b"a", b"b", b"z"] {
            builder.push(name, DIR);
        }
        let mut parent = b"z".to_vec();
        for _ in 1..depth {
            builder.push_nested(b"z", DIR, 0, &parent);
            parent.extend_from_slice(br"\z");
        }
    });
    let now = Instant::now();
    for action in ["select.all", "tree.open_all", "list.first", "list.extend_down"] {
        assert!(app.run_action(action, now));
    }
    assert_eq!(app.tab().rows(), depth + 2);
    app
}

fn pending_tree() -> App {
    let mut app = tree(false, 256, 0);
    let now = Instant::now();
    assert!(app.run_action("select.all", now));
    assert!(app.run_action("tree.open_all", now));
    let mut replies = 0;
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, path, view, out, .. }, .. } = effect {
            out.publish(snapshot(path, gen, view, |builder| {
                builder.push(b"inner", DIR);
                for i in 0..15 {
                    builder.push(format!("file{i}").as_bytes(), Meta::default());
                }
            }));
            replies += 1;
        }
    }
    assert_eq!(replies, 256);
    app
}

fn poll(app: &mut App) {
    assert!(app.poll());
    assert_eq!(app.tab().rows(), 256 * 17);
    assert_eq!(app.drain_effects().filter(|e| matches!(e, Effect::Provider { req: ProviderRequest::List { .. }, .. })).count(), 256);
}

fn wide_tree(c: &mut Criterion) {
    let fill = |builder: &mut ListingBuilder<'_>, n| {
        builder.push(b"root", DIR);
        for i in 0..n {
            builder.push_nested(format!("item{i}").as_bytes(), Meta::default(), 0, b"root");
        }
    };
    let mut app = tree_with(true, 1, |builder| fill(builder, 100_000));
    let now = Instant::now();
    assert!(app.run_action("list.first", now));
    let key = |app: &mut App, key, shift| {
        app.on_event(&Event::Key { key, mods: Mods { shift, ..Default::default() }, pressed: true }, now);
        app.drain_effects().for_each(drop);
    };
    key(&mut app, Key::Right, false);
    assert_eq!(app.tab().rows(), 100_001);
    key(&mut app, Key::Left, true);
    assert_eq!(app.tab().rows(), 1);
    bench(c, "repeat_shift_left", || {
        key(&mut app, Key::Left, true);
        assert_eq!(app.tab().rows(), 1);
    });
    let snap = |n| {
        let path = FsPath::parse(r"C:\bench").ok_or("path").unwrap_or_else(measure::fail);
        snapshot(path, 1, ViewSpec { tree: true, deep: true, ..Default::default() }, |builder| fill(builder, n))
    };
    let large = snap(100_000);
    let closed = || {
        let mut view = DirView::new(large.clone());
        view.set_shape(Some(FxHashSet::default()), FxHashSet::default());
        assert_eq!(view.rows().len(), 1);
        view
    };
    let expand = |view: &mut DirView| {
        view.set_shape(Some(FxHashSet::from_iter([b"root".to_vec()])), FxHashSet::default());
        assert_eq!(view.rows().len(), 100_001);
    };
    c.bench_function("cold_expand", |b| {
        if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
            let mut view = closed();
            let (_, calls, bytes, _, peak) = measure::sample(|| expand(&mut view));
            eprintln!("allocations cold_expand {calls} {bytes} peak={peak}");
            let small = snap(1);
            view.replace(small.clone());
            assert_eq!(view.rows().len(), 2);
            let (_, _, _, live, _) = measure::sample(|| drop(view));
            eprintln!("tree_after_replace retained={}", -live);
        }
        b.iter_batched_ref(closed, expand, BatchSize::PerIteration);
    });
}

fn trees(c: &mut Criterion) {
    wide_tree(c);
    for depth in [256, 512, 1024] {
        let mut app = unrelated_branch(depth);
        let now = Instant::now();
        bench(c, &format!("tree_close_unrelated_{depth}"), || {
            assert!(app.run_action("tree.close_all", now));
            assert_eq!(app.tab().rows(), depth + 2);
            assert!(app.run_action("tree.open", now));
            assert_eq!(app.tab().rows(), depth + 2);
            app.drain_effects().for_each(drop);
        });
    }
    for n in [64, 256] {
        let mut app = tree(true, n, 16);
        let now = Instant::now();
        bench(c, &format!("tree_recursive_{n}x16"), || {
            assert!(app.run_action("select.all", now));
            assert!(app.run_action("tree.open_all", now));
            assert_eq!(app.tab().rows(), n * 33);
            assert!(app.run_action("select.all", now));
            assert!(app.run_action("tree.close_all", now));
            assert_eq!(app.tab().rows(), n);
            app.drain_effects().for_each(drop);
        });
    }
    c.bench_function("tree_refresh_sizes_64x16", |b| {
        b.iter_batched_ref(
            || {
                let mut app = tree(true, 64, 16);
                let now = Instant::now();
                assert!(app.run_action("select.all", now));
                assert!(app.run_action("tree.open_all", now));
                app.prefs.auto_sizes = true;
                app
            },
            |app| {
                assert!(app.run_action("folder.refresh_stats", Instant::now()));
                assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::DirSizes { items, .. }, .. } if items.len() == 64 * 17)));
            },
            BatchSize::PerIteration,
        );
    });
    c.bench_function("tree_poll_256x16", |b| b.iter_batched_ref(pending_tree, poll, BatchSize::PerIteration));
    c.bench_function("tree_poll_single_empty", |b| {
        let count = std::env::var_os("FLIT_BENCH_ALLOC").is_some();
        b.iter_batched_ref(
            || {
                let mut app = pending_tree();
                assert!(app.poll());
                let replies: Vec<_> = app
                    .drain_effects()
                    .filter_map(|effect| match effect {
                        Effect::Provider { req: ProviderRequest::List { gen, path, view, out, .. }, .. } => Some((out, snapshot(path, gen, view, |_| {}))),
                        _ => None,
                    })
                    .collect();
                assert_eq!(replies.len(), 256);
                (app, replies)
            },
            |(app, replies)| {
                for (out, snap) in replies.drain(..4) {
                    out.publish(snap);
                    if count {
                        let (changed, calls, bytes, _, peak) = measure::sample(|| app.poll());
                        assert!(changed);
                        eprintln!("single_empty {calls} {bytes} {peak}");
                    } else {
                        assert!(app.poll());
                    }
                    assert_eq!(app.tab().rows(), 256 * 17);
                }
            },
            BatchSize::PerIteration,
        );
    });
    bench(c, "tree_requests_and_poll_256x16", || poll(&mut pending_tree()));
}

fn stats(c: &mut Criterion) {
    let path = FsPath::parse(r"C:\bench").ok_or("path").unwrap_or_else(measure::fail);
    let mut view = DirView::new(snapshot(path, 1, ViewSpec::default(), |builder| {
        for i in 0..1_000_000 {
            builder.push(format!("dir{i}").as_bytes(), DIR);
        }
    }));
    let mut batch: Vec<_> = (0..100).map(|i| (i * 10_000, DirStats::default())).collect();
    bench(c, "stats_batch_100x1m", || {
        for (_, stats) in &mut batch {
            stats.size += 1;
        }
        view.set_dir_stats_many(&batch);
        assert_eq!(view.listing().stats(batch[99].0), Some(batch[99].1));
    });
    let mut stats = DirStats::default();
    bench(c, "stats_single_1m", || {
        stats.size += 1;
        view.set_dir_stats(0, stats);
        assert_eq!(view.listing().stats(0), Some(stats));
    });
}

fn updates(c: &mut Criterion) {
    let path = FsPath::parse(r"C:\bench").ok_or("path").unwrap_or_else(measure::fail);
    let mut view = DirView::new(snapshot(path, 1, ViewSpec::default(), |builder| {
        for i in 0..1_000_000 {
            builder.push(format!("file{i}.txt").as_bytes(), Meta::default());
        }
    }));
    let mut change = DirChange { kind: ChangeKind::Modified, name: b"file1.txt".to_vec(), label: Label::Keep, meta: Some(Meta::default()) };
    for (name, filter) in [("selected", ""), ("filtered", "file1")] {
        view.set_filter(filter);
        view.select_all();
        let count = view.selected_count();
        assert!(count > 100_000);
        bench(c, &format!("watch_{name}_1m"), || {
            if let Some(meta) = &mut change.meta {
                meta.size += 1;
            }
            view.apply(&change);
            assert_eq!(view.selected_count(), count);
        });
    }
}

fn tags(c: &mut Criterion) {
    bench(c, "tags_empty_snapshot", || Arc::new(Tags::default()));
    let folder = FsPath::parse(r"C:\photos").ok_or("path").unwrap_or_else(measure::fail);
    let mut store = TagStore::default();
    store.files.insert(FileKey { volume: 1, id: 0 }, Tagged { mask: 1, path: folder.join(b"photo0") });
    bench(c, "tags_single_snapshot", || Arc::new(Tags::new(1, &store, &Default::default())));
    for k in 1..MAX_TAGS {
        store.add(&format!("tag{k}"), 0).unwrap_or_else(measure::fail);
    }
    for id in 0..10_000 {
        let path = folder.join(format!("photo{id}").as_bytes());
        store.files.insert(FileKey { volume: 1, id }, Tagged { mask: 1 | (1 << (id % 32)), path });
    }
    let publish = || Tags::new(1, &store, &Default::default());
    let tags = publish();
    assert_eq!(tags.count(0), 10_000);
    eprintln!("Tags size {}", size_of::<Tags>());
    bench(c, "tags_publish_10k", publish);
    bench(c, "tags_counts_32x10k", || (0..MAX_TAGS).map(|k| std::hint::black_box(&tags).count(k)).sum::<usize>());
}

fn wave7(c: &mut Criterion) {
    use flit_core::provider::FileOp;
    use flit_core::query_attrs::finish_folder_counts;
    use std::hint::black_box;

    let dest = FsPath::parse(r"C:\bench").ok_or("path").unwrap_or_else(measure::fail);
    let items = (0..4096).map(|i| dest.join(format!("report-{i}.txt").as_bytes())).collect();
    let op = FileOp::Copy { items, dest };
    bench(c, "wave7_all_paths_4096", || black_box(&op).all_paths(|p| !p.case_sensitive()));

    let counts: Vec<_> = (0..20_000).map(|i| (format!("dir{i:05}").into_bytes(), i * 7919 % 101)).collect();
    c.bench_function("wave7_top_counts_20k", |b| {
        b.iter_batched(|| counts.clone(), finish_folder_counts, BatchSize::LargeInput);
    });

    let bytes = (0..flit_core::preview::HEX_BYTES).map(|i| i as u8).collect::<Vec<_>>();
    bench(c, "wave7_hex_doc", || flit_core::preview::hex_doc(black_box(&bytes), bytes.len() as u64));
}

criterion_group!(algorithms, wave7, trees, stats, updates, tags);
criterion_main!(algorithms);
