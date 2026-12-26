#[path = "../../../tools/measure/allocations.rs"]
pub mod allocations;
#[path = "search/synthetic.rs"]
mod synthetic;

use flit_core::git::{self, LogParser};
use flit_core::hash::{FxHashMap, FxHashSet};
use flit_core::listing::{ChangeKind, Label};
use flit_core::open::{OpenTarget, Route};
use flit_core::preview::{json, FolderSummary};
use flit_core::query_attrs::{finish_folder_counts, FacetCounts};
use flit_core::sort::{self, CaseMode, ViewSpec};
use flit_core::tags::{FileKey, TagStore, Tagged, Tags};
use flit_core::thumbs::ThumbAtlas;
use flit_core::ui::space_map::{Batch, Report, NO_EXTENSION};
use flit_core::ui::{App, Effect, Persisted};
use flit_core::view::DirView;
use flit_core::{DirChange, DirSnapshot, Entry, FsPath, ListingBuilder, Location, Meta, ProviderRequest};
use flit_search::index::{IndexRecord, IndexSink, VolumeIndex};
use flit_search::snapshot;
use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn stage<T>(name: &str, run: impl FnOnce() -> T) -> T {
    let (result, calls, bytes, live, peak) = allocations::sample(run);
    println!("{name} calls={calls} bytes={bytes} live={live} peak={peak}");
    if std::env::var_os("FLIT_MEMORY_WAIT").is_some() {
        let _ = std::io::stdin().read_line(&mut String::new());
    }
    result
}

fn directory(n: usize) {
    let Some(path) = FsPath::parse(r"C:\bench") else { std::process::exit(1) };
    let mut view = stage("listing", || {
        let mut batch = |_: &ListingBuilder<'_>| true;
        let mut b = ListingBuilder::new(CaseMode::Insensitive, &mut batch);
        let mut name = String::new();
        for i in 0..n {
            name.clear();
            let id = (i * 7919) % n;
            let stem = ["Report", "IMG", "Документ", "main"][id % 4];
            let _ = write!(name, "{stem} {id}.txt");
            b.push(name.as_bytes(), Meta::default());
        }
        b.listing.shrink();
        b.keys.shrink();
        let view = ViewSpec::default();
        let mut order = Vec::new();
        sort::sort(&b.listing, &b.keys, view, &mut order);
        DirView::new(Arc::new(DirSnapshot { gen: 1, path: path.clone(), listing: b.listing, keys: b.keys, order, view, done: true, error: None, elapsed: Duration::ZERO }))
    });
    assert_eq!(view.rows().len(), n);
    assert!(stage("find", || view.find(b"Report 4.txt")).is_some());
    let added = DirChange { kind: ChangeKind::Added, name: b"new file 123.txt".to_vec(), meta: Some(Meta::default()), label: Label::Keep };
    stage("add", || view.apply(&added));
    assert_eq!(view.rows().len(), n + 1);
    let mut snap = view.snap().clone();
    stage("drop_view", || drop(view));
    let now = Instant::now();
    let mut app = App::new(Persisted { path: Location::Local(path), ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, out, .. }, .. } = effect {
            Arc::make_mut(&mut snap).gen = gen;
            out.publish(snap.clone());
        }
    }
    let weak = Arc::downgrade(&snap);
    drop(snap);
    app.poll();
    assert_eq!(app.tab().rows(), n + 1);
    assert!(app.run_action("select.all", now));
    assert!(stage("history", || app.run_action("nav.up", now)));
    stage("close", || drop(app));
    assert!(weak.upgrade().is_none());
}

fn close_tab() {
    let now = Instant::now();
    let Some(folder) = Location::parse(r"C:\bench") else { std::process::exit(1) };
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1400, 900), now);
    app.drain_effects().for_each(drop);
    app.dispatch(vec![Route { folder, select: None }], OpenTarget::NewTab, now);
    let mut weak = None;
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, path, view, out, .. }, .. } = effect {
            let mut accept = |_: &ListingBuilder<'_>| true;
            let mut b = ListingBuilder::new(CaseMode::Insensitive, &mut accept);
            for i in 0..100_000 {
                b.push(format!("photo-{i}.jpg").as_bytes(), Meta::default());
            }
            b.listing.shrink();
            b.keys.shrink();
            let snap = Arc::new(DirSnapshot { gen, path, listing: b.listing, keys: b.keys, order: (0..100_000).collect(), view, done: true, error: None, elapsed: Duration::ZERO });
            weak = Some(Arc::downgrade(&snap));
            out.publish(snap);
        }
    }
    app.poll();
    assert_eq!(app.tab().rows(), 100_000);
    assert!(app.run_action("select.all", now));
    assert!(stage("close_tab", || app.run_action("tab.close", now)));
    assert!(weak.is_some_and(|s| s.upgrade().is_none()));
    assert_ne!(app.tab().rows(), 100_000);
}

fn remove_tree() {
    let mut v = VolumeIndex::new("C:", b"C:\\", b'\\');
    let root = IndexRecord { id: 5, parent: 5, name: b".", size: 0, modified: 0, attrs: flit_core::attr::DIR };
    v.upsert(&root);
    v.upsert(&IndexRecord { id: 6, name: b"photos", ..root });
    for id in 10..100_010 {
        v.upsert(&IndexRecord { id, parent: 6, name: format!("photo-{id}.jpg").as_bytes(), attrs: 0, ..root });
    }
    v.commit();
    v.shrink();
    v.remove(6);
    stage("cascade", || v.commit());
    assert_eq!(v.live(), 0);
    stage("unload_tree", || drop(v));
}

fn index(n: usize) {
    let mut volume = synthetic::synthetic(n);
    volume.shrink();
    let mut bytes = Vec::new();
    snapshot::try_save(&volume, Default::default(), &mut bytes).unwrap_or_else(|_| std::process::exit(1));
    stage("save", || snapshot::try_save(&volume, Default::default(), &mut bytes).unwrap_or_else(|_| std::process::exit(1)));
    drop(volume);
    let Ok((mut loaded, _)) = stage("load", || snapshot::load(&bytes)) else { std::process::exit(1) };
    assert_eq!(loaded.live(), n);
    stage("delete_half", || {
        for id in n / 2..n {
            loaded.remove(100 + id as u64);
        }
    });
    stage("compact", || loaded.commit());
    assert_eq!(loaded.live(), n / 2);
    stage("unload", || drop(loaded));
}

fn thumbnails() {
    let mut atlas = ThumbAtlas::default();
    let pixels = vec![255; 64 * 64 * 4];
    for pass in 0..2 {
        stage(if pass == 0 { "fill" } else { "evict" }, || {
            for key in 1..=4096 {
                if key % 32 == 1 {
                    atlas.begin_frame();
                    atlas.uploads.clear();
                }
                assert!(atlas.insert(pass * 4096 + key, 64, 64, &pixels));
            }
        });
        assert_eq!(atlas.len(), 4096);
    }
}

fn view_buffers() {
    let Some(path) = FsPath::parse(r"C:\bench") else { std::process::exit(1) };
    let mut accept = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Insensitive, &mut accept);
    for id in 0..100_000 {
        b.push(format!("file.ext{id:05}").as_bytes(), Meta::default());
    }
    let mut view = ViewSpec::default();
    view.group.field = sort::GroupField::Type;
    let mut order = Vec::new();
    sort::sort(&b.listing, &b.keys, view, &mut order);
    let flat = order.clone();
    let mut v = DirView::new(Arc::new(DirSnapshot { gen: 1, path, listing: b.listing, keys: b.keys, order, view, done: true, error: None, elapsed: Duration::ZERO }));
    assert_eq!(v.groups().len(), 100_000);
    let hidden = |i| FxHashSet::from_iter([flit_core::view::type_key(v.listing(), i)]);
    let (a, b) = (hidden(1), hidden(2));
    v.set_shape(None, a);
    stage("switch_type", || v.set_shape(None, b));
    assert_eq!(v.row_of(2), None);
    assert_eq!(v.rows().len(), 99_999);
    stage("show_types", || v.set_shape(None, FxHashSet::default()));
    assert_eq!(v.rows().len(), 100_000);
    assert!(sort::is_sorted(v.listing(), &v.snap().keys, &ViewSpec::default(), &flat));
    stage("ungroup", || v.merge_order(flat, ViewSpec::default(), 100_000));
    assert!(v.groups().is_empty());
}

fn summary_buffers() {
    let mut preview = FolderSummary::default();
    let mut facets = FacetCounts::default();
    let mut folders = Vec::with_capacity(20_000);
    for id in 0..20_000 {
        let name = format!("report.ext{id:05}");
        preview.add(name.as_bytes(), false, false, 1, 0);
        facets.add(name.as_bytes(), Meta::default(), 0);
        folders.push((name.into_bytes(), 1));
    }
    let types = preview.finish(true).types;
    let extensions = facets.finish().extensions;
    let counts = finish_folder_counts(folders);
    assert_eq!((types.len(), extensions.len(), counts.len()), (5, 128, 256));
    stage("drop_types", || drop(types));
    stage("drop_extensions", || drop(extensions));
    stage("drop_folders", || drop(counts));
}

fn long_extensions() {
    for len in [24, 25, 32] {
        let prefix = "A".repeat(len - 5);
        let names: Vec<_> = (0..20_000).map(|id| format!("n.{prefix}{id:05}")).collect();
        println!("extension_bytes={len}");
        let facets = stage("unique_facets", || {
            let mut facets = FacetCounts::default();
            for name in &names {
                facets.add(name.as_bytes(), Meta::default(), 0);
            }
            facets
        });
        let folder = stage("unique_preview", || {
            let mut folder = FolderSummary::default();
            for name in &names {
                folder.add(name.as_bytes(), false, false, 1, 0);
            }
            folder
        });
        assert_eq!(facets.finish().extensions[..5], folder.finish(true).types);
    }
}

fn repeated_modifications() {
    let root = IndexRecord { id: 1, parent: 1, name: b".", size: 0, modified: 0, attrs: flit_core::attr::DIR };
    for n in [32_768, 32_769, 65_536, 65_537] {
        let mut volume = VolumeIndex::new("C:", b"C:\\", b'\\');
        volume.upsert(&root);
        let mut update = |modified| {
            for id in 2..n + 2 {
                volume.upsert(&IndexRecord { id, name: b"a.txt", attrs: 0, modified, ..root });
            }
            assert!(volume.commit());
            if modified == 0 {
                volume.shrink();
            }
        };
        update(0);
        println!("modified_files={n}");
        for modified in 1..=3 {
            stage("modify_batch", || update(modified));
        }
        assert!(volume.modified[1..].iter().all(|&m| m == 3));
    }
}

fn git_folders() {
    let mut porcelain = String::new();
    for i in 0..100_000 {
        let _ = write!(porcelain, " M crate-{:03}/src/f{i}.rs\0", i / 1000);
    }
    let status = stage("git_status", || git::parse_status(porcelain.as_bytes(), b""));
    assert_eq!(status.len(), 100);
    let commits = stage("git_log", || {
        let mut parser = LogParser::new();
        let mut commits = FxHashMap::default();
        parser.feed(b"\x1e0123456789abcdef\x1f0123456\x1fA\x1f1700000000\x1fMove modules", &mut commits);
        for (_, _, name) in git::status_entries(porcelain.as_bytes()) {
            parser.feed(name, &mut commits);
        }
        commits
    });
    assert_eq!(commits.len(), 100);
}

fn metadata() {
    let Some(path) = FsPath::parse(r"C:\work\projects\flit\images") else { std::process::exit(1) };
    let names: Vec<_> = (0..100_000).map(|id| format!("photo-{id}.jpg")).collect();
    let paths = stage("parse_paths", || (0..10_000).filter_map(|_| FsPath::parse_bytes(path.as_bytes())).collect::<Vec<_>>());
    assert_eq!(paths.len(), 10_000);
    drop(paths);
    let store = stage("tag_store", || {
        let mut store = TagStore::default();
        store.files.reserve(names.len());
        for (i, name) in names.iter().enumerate() {
            store.files.insert(FileKey { volume: 1, id: i as u64 }, Tagged { path: path.join(name.as_bytes()), mask: 1 });
        }
        store
    });
    let tags = stage("tags", || Tags::new(1, &store, &Default::default()));
    assert_eq!(tags.files.len(), names.len());
    assert!(tags.has_volume(1));
    drop(tags);
    let mut store = store;
    stage("delete_tag", || assert!(store.delete(0)));
    assert!(store.files.is_empty());
    stage("drop_empty_store", || drop(store));
    let summary = stage("preview_folder", || {
        let mut folder = FolderSummary::default();
        for name in names.iter().take(20_000) {
            folder.add(name.as_bytes(), false, false, 1, 0);
        }
        folder.finish(true)
    });
    assert_eq!(summary.types, [("jpg".to_owned(), 20_000)]);
    let mut batch = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Insensitive, &mut batch);
    for name in &names {
        b.push(name.as_bytes(), Meta::default());
    }
    b.keys.shrink();
    b.listing.set_label(0, "Фотографии");
    stage("relabel", || b.keys.relabel(&b.listing));
    assert_eq!(b.keys.len(), names.len());
    let map = stage("space_map", || {
        let mut map = Report::new();
        for (k, part) in names.chunks(4096).enumerate() {
            let mut batch = Batch::default();
            for (i, name) in part.iter().enumerate() {
                let size = (k * 4096 + i) as u64;
                batch.push(0, name.as_bytes(), NO_EXTENSION, size, size);
            }
            map.apply(batch);
        }
        map.sort(0);
        map
    });
    assert_eq!(map.children(0).len(), names.len());
    stage("crumbs", || path.crumbs());
}

fn main() {
    println!("Entry={} FsPath={} Location={} DirSnapshot={} DirView={}", size_of::<Entry>(), size_of::<FsPath>(), size_of::<Location>(), size_of::<DirSnapshot>(), size_of::<DirView>());
    rayon::broadcast(|_| ());
    for n in [100_000, 1_000_000] {
        println!("entries={n}");
        directory(n);
        index(n);
    }
    close_tab();
    remove_tree();
    thumbnails();
    let record = r#"{"name":"Документ","id":123,"tags":["photo","work"],"meta":{"pending":false,"size":128}}"#;
    let data = format!("[{}]", vec![record; 10_000].join(","));
    let tree = stage("json", || json::parse(data.as_bytes(), b"json", || true));
    assert_eq!(tree.as_ref().map(|t| t.data.nodes.len()), Ok(90_001));
    metadata();
    git_folders();
    view_buffers();
    summary_buffers();
    long_extensions();
    repeated_modifications();
}
