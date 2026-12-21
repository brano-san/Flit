mod measure {
    include!("../../../tools/measure/bench.rs");
    pub(super) use allocations::sample;
}
#[path = "workloads/frame.rs"]
mod frame;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion};
use flit_core::listing::{ChangeKind, Label};
use flit_core::preview::{self, html, json, pdf, syntax};
use flit_core::sort::{self, CaseMode, ViewSpec};
use flit_core::tags::{FileKey, TagStore, Tagged};
use flit_core::ui::Bitmap;
use flit_core::view::DirView;
use flit_core::{attr, DirChange, DirSnapshot, FsPath, ListingBuilder, Meta};
use measure::bench;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

fn entries(n: usize) -> Vec<(Vec<u16>, Meta)> {
    (0..n)
        .map(|i| {
            let id = (i as u64 * 7919) % n as u64;
            let (stem, ext) = match id % 4 {
                0 => ("Report", "txt"),
                1 => ("IMG", "jpg"),
                2 => ("Документ", "pdf"),
                _ => ("main", "rs"),
            };
            let dir = id.is_multiple_of(10);
            let name = if dir { format!("folder {id}") } else { format!("{stem} {id}.{ext}") };
            let meta = Meta { size: if dir { 0 } else { id * 7919 }, modified: 133_700_000_000_000_000 + id as i64 * 10_000_000, attrs: if dir { attr::DIR } else { 0 }, ..Default::default() };
            (name.encode_utf16().collect(), meta)
        })
        .collect()
}

fn snapshot(path: FsPath, input: &[(Vec<u16>, Meta)], view: ViewSpec, gen: u64) -> Arc<DirSnapshot> {
    let mut on_batch = |_: &ListingBuilder<'_>| true;
    let mut builder = ListingBuilder::new(CaseMode::Insensitive, &mut on_batch);
    for (name, meta) in input {
        builder.push_utf16(name, *meta);
    }
    builder.listing.shrink();
    builder.keys.shrink();
    let mut order = Vec::new();
    sort::sort(&builder.listing, &builder.keys, view, &mut order);
    Arc::new(DirSnapshot { gen, path, listing: builder.listing, keys: builder.keys, order, view, done: true, error: None, elapsed: Duration::ZERO })
}

fn recycle_bin(c: &mut Criterion) {
    let input = vec![("README.md".encode_utf16().collect(), Meta::default()); 10_000];
    let snap = snapshot(FsPath::recycle_bin(), &input, ViewSpec::default(), 1);
    bench(c, "recycle_first_lookup_10k", || DirView::new(snap.clone()).find(black_box(b"README.md")));
    let mut view = DirView::new(snap);
    assert_eq!(view.find(b"README.md"), Some(0));
    bench(c, "recycle_restore_1k_of_10k", || {
        for _ in 0..1000 {
            black_box(view.find(black_box(b"README.md")));
        }
    });
}

fn directories(c: &mut Criterion) {
    let path = FsPath::parse(r"C:\bench").ok_or("directory path").unwrap_or_else(measure::fail);
    for (label, n) in [("10k", 10_000), ("100k", 100_000), ("1m", 1_000_000)] {
        let input = entries(n);
        let build = || snapshot(path.clone(), black_box(&input), ViewSpec::default(), 1);
        bench(c, &format!("snapshot_utf16_{label}"), build);
        let snap = build();
        assert_eq!(snap.order.len(), n);
        if n == 100_000 {
            c.bench_function("watch_first_lookup_100k", |b| {
                b.iter(|| {
                    let mut view = DirView::new(snap.clone());
                    black_box(view.find(b"Report 4.txt"))
                });
            });
            let added = DirChange { kind: ChangeKind::Added, name: b"new file 123.txt".to_vec(), meta: Some(Meta::default()), label: Label::Keep };
            c.bench_function("watch_add_100k", |b| {
                b.iter_batched_ref(
                    || {
                        let mut view = DirView::new(Arc::new((*snap).clone()));
                        assert!(view.find(b"Report 4.txt").is_some());
                        view
                    },
                    |view| view.apply(black_box(&added)),
                    BatchSize::PerIteration,
                );
            });
        }
        bench(c, &format!("snapshot_sort_{label}"), || {
            let mut order = Vec::new();
            sort::sort(black_box(&snap.listing), &snap.keys, snap.view, &mut order);
            order
        });
        let mut view = DirView::new(snap);
        view.set_filter("report");
        assert_eq!(view.rows().len(), n / 5);
        view.set_filter("");
        bench(c, &format!("snapshot_filter_{label}"), || {
            view.set_filter(black_box("report"));
            let count = view.rows().len();
            view.set_filter("");
            count
        });
        let mut change = DirChange { kind: ChangeKind::Modified, name: b"Report 4.txt".to_vec(), meta: Some(Meta::default()), label: Label::Keep };
        assert!(view.find(&change.name).is_some());
        bench(c, &format!("watch_modify_{label}"), || {
            if let Some(meta) = &mut change.meta {
                meta.modified += 1;
            }
            view.apply(black_box(&change));
        });
        bench(c, &format!("watch_visibility_{label}"), || {
            for attrs in [attr::HIDDEN, 0] {
                change.meta = Some(Meta { attrs, ..Default::default() });
                view.apply(black_box(&change));
            }
        });
        assert_eq!(view.rows().len(), n);
        for i in [3, n / 2, n - 1] {
            view.set_selected(i as u32, true);
        }
        bench(c, &format!("selection_sparse_{label}"), || black_box(&view).selected().count());
        view.select_all();
        bench(c, &format!("selection_dense_{label}"), || black_box(&view).selected().count());
    }
}

fn typing(c: &mut Criterion) {
    let path = FsPath::parse(r"C:\bench").ok_or("directory path").unwrap_or_else(measure::fail);
    {
        let input: Vec<_> = (0..1_000_000).map(|i| (format!("r{i:06}").encode_utf16().collect(), Meta::default())).collect();
        let mut view = DirView::new(snapshot(path.clone(), &input, ViewSpec::default(), 1));
        view.set_filter("r");
        bench(c, "filter_empty_retype_1m", || {
            view.set_filter(black_box("rx"));
            assert!(view.rows().is_empty());
            view.set_filter(black_box("r"));
            assert_eq!(view.rows().len(), 1_000_000);
        });
    }
    let prefix = "Отчёт за декабрь — ".repeat(6);
    let name = format!("{prefix}012345.txt");
    let mut key = Vec::with_capacity(name.len());
    bench(c, "long_prefix_key", || {
        key.clear();
        sort::encode_key(black_box(name.as_bytes()), CaseMode::Insensitive, &mut key);
        black_box(&key);
    });
    let input: Vec<_> = (0..100_000).map(|i| (format!("{prefix}{:06}.txt", (i * 7919) % 100_000).encode_utf16().collect(), Meta::default())).collect();
    let build = || snapshot(path.clone(), &input, ViewSpec::default(), 1);
    bench(c, "long_prefix_snapshot_100k", build);
    let snap = build();
    bench(c, "long_prefix_sort_100k", || {
        let mut order = Vec::new();
        sort::sort(black_box(&snap.listing), &snap.keys, snap.view, &mut order);
        order
    });
    let mut view = DirView::new(snap);
    bench(c, "long_prefix_typing_100k", || {
        for needle in ["99", "999", "9999", "99999"] {
            view.set_filter(black_box(needle));
        }
        let count = view.rows().len();
        view.set_filter("");
        count
    });
    if let Some(root) = std::env::var_os("FLIT_BENCH_DATA") {
        for label in ["10k", "100k"] {
            let dir = std::path::Path::new(&root).join(format!("flat_{label}"));
            let mut files: Vec<_> = std::fs::read_dir(dir).unwrap_or_else(measure::fail).map(|entry| entry.unwrap_or_else(measure::fail).file_name()).collect();
            files.sort_unstable();
            let input: Vec<_> = files.iter().map(|name| (name.to_string_lossy().encode_utf16().collect(), Meta::default())).collect();
            let mut view = DirView::new(snapshot(path.clone(), &input, ViewSpec::default(), 1));
            bench(c, &format!("flat_typing_{label}"), || {
                for needle in ["r", "re", "rep", "repo", "repor", "report"] {
                    view.set_filter(black_box(needle));
                }
                let count = view.rows().len();
                view.set_filter("");
                count
            });
        }
    }
}

fn shared_initials(c: &mut Criterion) {
    let mut run = |label, n, name: fn(usize, usize) -> String| {
        let mut batch = |_: &ListingBuilder<'_>| true;
        let mut builder = ListingBuilder::new(CaseMode::Insensitive, &mut batch);
        for i in 0..n {
            builder.push(name(i, i * 7919 % 100_000).as_bytes(), Meta::default());
        }
        let sort = || {
            let mut order = Vec::new();
            sort::sort(black_box(&builder.listing), &builder.keys, ViewSpec::default(), &mut order);
            order
        };
        if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
            let order = sort();
            eprintln!("order {label} {} {}", order.len(), order.capacity());
        }
        bench(c, label, sort);
    };
    for (label, n) in [("screenshot_sort_empty", 0), ("screenshot_sort_one", 1), ("screenshot_sort_eight", 8), ("screenshot_sort_16385", 16_385)] {
        run(label, n, |_, id| format!("Screenshot ({id}).png"));
    }
    run("downloads_sort_100k", 100_000, |_, id| format!("Download_{id:05}.zip"));
    run("downloads_outlier_sort_100k", 100_000, |i, id| if i == 0 { "data.csv".into() } else { format!("Download_{id:05}.zip") });
    run("downloads_logs_sort_100k", 100_000, |i, id| if i.is_multiple_of(2) { format!("Data_log_{id:05}.csv") } else { format!("Download_{id:05}.zip") });
    run("screenshots_scans_sort_100k", 100_000, |i, id| if i.is_multiple_of(2) { format!("Screenshot ({id}).png") } else { format!("Scan_page_{id:05}.png") });
}

fn distinct_prefixes(c: &mut Criterion) {
    let mut batch = |_: &ListingBuilder<'_>| true;
    let mut builder = ListingBuilder::new(CaseMode::Insensitive, &mut batch);
    for i in 0..100_000u64 {
        let id = i.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        builder.push(format!("{id:016x}.dat").as_bytes(), Meta::default());
    }
    bench(c, "random_prefix_sort_100k", || {
        let mut order = Vec::new();
        sort::sort(black_box(&builder.listing), &builder.keys, ViewSpec::default(), &mut order);
        assert_eq!(order.len(), 100_000);
        order
    });
    for (i, entry) in builder.listing.entries.iter_mut().enumerate() {
        if i % 100 != 0 {
            entry.attrs |= attr::HIDDEN;
        }
    }
    bench(c, "mostly_hidden_sort_100k", || {
        let mut order = Vec::new();
        sort::sort(black_box(&builder.listing), &builder.keys, ViewSpec::default(), &mut order);
        assert_eq!(order.len(), 1000);
        order
    });
}

fn long_json_fields(c: &mut Criterion) {
    let mib = 1 << 20;
    for name in ["long_tail", "mixed_chunks", "long_ascii", "growing"] {
        let mut job = None;
        c.bench_function(name, |b| {
            let filter = job.get_or_insert_with(|| {
                let text = match name {
                    "long_tail" => format!(r#""{}Д""#, "X".repeat(4 * mib)),
                    "mixed_chunks" => format!("[{}]", vec![format!(r#""{}Д""#, "X".repeat(4096)); 1024].join(",")),
                    "long_ascii" => format!(r#""{}""#, "X".repeat(4 * mib)),
                    _ => format!(r#"["{}X","{}"]"#, "X".repeat(3 * mib), "X".repeat(3 * mib)),
                };
                let tree = json::parse(text.as_bytes(), b"json", || true).unwrap_or_else(measure::fail);
                let filter = json::Filter { gen: 0, cancel: Default::default(), data: tree.data, query: "missing".into() };
                assert!(filter.run().is_some_and(|rows| rows.is_empty()));
                filter
            });
            let run = || black_box(&*filter).run().ok_or("cancelled JSON filter").unwrap_or_else(measure::fail);
            if std::env::var_os("FLIT_BENCH_ALLOC").is_some() {
                let (_, calls, bytes, _, peak) = measure::sample(run);
                eprintln!("allocations {name} {calls} {bytes} peak={peak}");
            }
            b.iter(run);
        });
    }
}

fn inspector(c: &mut Criterion) {
    long_json_fields(c);
    let record = r#"{"name":"Документ","id":123,"tags":["photo","work"],"meta":{"pending":false,"size":128}}"#;
    let data = format!("[{}]", vec![record; 10_000].join(","));
    let parse = || json::parse(black_box(data.as_bytes()), b"json", || true).unwrap_or_else(measure::fail);
    let tree = parse();
    assert_eq!(tree.data.nodes.len(), 90_001);
    bench(c, "json_tree_10k", parse);
    for (name, query, expected) in [("json_filter_10k", "документ", 20_001), ("json_filter_miss_10k", "missing", 0), ("json_filter_index_10k", "9999", 2)] {
        let filter = json::Filter { gen: 0, cancel: Default::default(), data: tree.data.clone(), query: query.into() };
        let search = || black_box(&filter).run().ok_or("cancelled JSON filter").unwrap_or_else(measure::fail);
        assert_eq!(search().len(), expected);
        bench(c, name, search);
    }

    let page = r#"<article><h2>News</h2><p>Text &amp; <strong>more</strong> <a href="/news">читать</a></p></article>"#.repeat(300);
    let render = || html::build(black_box(page.as_bytes()), false, || true).ok_or("html").unwrap_or_else(measure::fail);
    assert!(render().text.contains("читать"));
    bench(c, "html_reading", render);
    let deep = format!("{}text{}", "<i>".repeat(6000), "</b>".repeat(6000));
    bench(c, "html_unmatched_6k", || html::build(black_box(deep.as_bytes()), false, || true).ok_or("html").unwrap_or_else(measure::fail));
    let distinct = (0..8000).map(|i| format!("<x{i}>")).collect::<String>();
    bench(c, "html_distinct_8k", || html::build(black_box(distinct.as_bytes()), false, || true).ok_or("html").unwrap_or_else(measure::fail));
    let markdown = "## Section\n\n- **Title** and [link](page.md)\n- Example with ~text~\n\n".repeat(140);
    bench(c, "markdown_doc", || preview::markdown_doc(black_box(&markdown)));
    let rust = "pub fn sum(xs: &[u32]) -> u32 {\n    xs.iter().fold(0, |acc, x| acc + x)\n}\n".repeat(128);
    let code = syntax::by_ext("rs").ok_or("Rust syntax").unwrap_or_else(measure::fail);
    bench(c, "syntax_rust_doc", || preview::text_doc(black_box(&rust), Some(code)));
    let mut output = String::from("Title: Example\nAuthor: Author\nPages: 512\n");
    for i in 1..=512 {
        output.push_str(&format!("Page {i} size: 595 x 842 pts (A4)\nPage {i} rot: 0\n"));
    }
    bench(c, "pdfinfo_512", || pdf::document(black_box(output.as_bytes())).ok_or("pdfinfo").unwrap_or_else(measure::fail));
    let image = Bitmap { width: 1920, height: 1080, rgba: vec![128; 1920 * 1080 * 4] };
    bench(c, "raster_1080p_to_256", || preview::reduced_raster(black_box(&image), 256).ok_or("raster").unwrap_or_else(measure::fail));
}

fn tags(c: &mut Criterion) {
    let folder = FsPath::parse(r"C:\photos").ok_or("tags path").unwrap_or_else(measure::fail);
    let mut store = TagStore::default();
    for id in 0..10_000 {
        let path = folder.join(format!("photo-{id}.jpg").as_bytes());
        store.files.insert(FileKey { volume: 1, id }, Tagged { mask: 1, path });
    }
    bench(c, "tag_store_encode_10k", || postcard::to_stdvec(black_box(&store)).unwrap_or_else(measure::fail));
}

criterion_group!(workloads, inspector, frame::list, frame::operations, frame::search, frame::inspector_json, frame::inspector_folder, frame::inspector_props, tags, recycle_bin, directories, typing, shared_initials, distinct_prefixes, frame::tree, frame::changes);
criterion_main!(workloads);
