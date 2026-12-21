use super::{bench, entries, measure, snapshot};
use criterion::Criterion;
use flit_core::input::Event;
use flit_core::preview::{json, FolderSummary, PreviewData, FOLDER_ROWS};
use flit_core::text::{FontMetrics, FontStyle, Gfx, GlyphBitmap, GlyphKey, ShapedGlyph, ShapedText, TextBackend};
use flit_core::ui::{App, Effect, PaneState, Persisted, SearchEvent, SearchRequest, SearchRow};
use flit_core::{attr, sort, DirChange, DirSnapshot, ListingBuilder, Location, Meta, ProviderEvent, ProviderRequest};
use flit_core::listing::{ChangeKind, Label};
use std::sync::Arc;
use std::hint::black_box;
use std::time::Instant;

struct Mono;

impl TextBackend for Mono {
    fn shape(&mut self, text: &str, _: FontStyle, out: &mut ShapedText) {
        out.glyphs.clear();
        for (i, (b, c)) in text.char_indices().enumerate() {
            out.glyphs.push(ShapedGlyph { font: 0, id: c as u16, x: i as f32 * 10.0, y: 0.0, cluster: b as u32 });
        }
        out.width = out.glyphs.len() as f32 * 10.0;
    }

    fn rasterize(&mut self, key: GlyphKey, out: &mut GlyphBitmap) -> bool {
        if key.id == ' ' as u16 {
            return false;
        }
        *out = GlyphBitmap { left: 1, top: 7, width: 6, height: 8, data: vec![255; 48], color: false, lcd: false };
        true
    }

    fn metrics(&mut self, _: FontStyle) -> FontMetrics {
        FontMetrics { ascent: 8.0, descent: 2.0 }
    }
}

pub fn list(c: &mut Criterion) {
    let path = Location::parse(r"C:\bench").ok_or("location").unwrap_or_else(measure::fail);
    let now = Instant::now();
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    app.animations = false;
    let mut gfx = Gfx::new(Mono, 1024);
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, path, view, out, .. }, .. } = effect {
            out.publish(snapshot(path, &entries(50_000), view, gen));
        }
    }
    app.frame(&mut gfx, now);
    app.drain_effects().for_each(drop);
    assert_eq!(app.tab().rows(), 50_000);
    assert!(app.visible_rows().2 > 0);
    assert!(!gfx.dl.instances.is_empty());
    bench(c, "frame_list_50k", || {
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
    let mut width = 1400;
    bench(c, "layout_resize_50k", || {
        width = 2801 - width;
        app.on_event(&Event::Resized { width, height: 900 }, now);
        black_box(&app);
        app.drain_effects().for_each(drop);
    });
    let mut dy = 1.0;
    bench(c, "frame_wheel_50k", || {
        dy = -dy;
        app.on_event(&Event::Wheel { dx: 0.0, dy }, now);
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
}

pub fn operations(c: &mut Criterion) {
    let path = Location::parse(r"C:\bench").ok_or("location").unwrap_or_else(measure::fail);
    let now = Instant::now();
    let new_app = || App::new(Persisted { path: path.clone(), ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    let mut app = new_app();
    let snap = app
        .drain_effects()
        .find_map(|effect| match effect {
            Effect::Provider { req: ProviderRequest::List { path, view, gen, .. }, .. } => Some(snapshot(path, &entries(10_000), view, gen)),
            _ => None,
        })
        .ok_or("list")
        .unwrap_or_else(measure::fail);
    let duplicate = || {
        let mut app = new_app();
        for effect in app.drain_effects() {
            if let Effect::Provider { req: ProviderRequest::List { out, .. }, .. } = effect {
                out.publish(snap.clone());
            }
        }
        app.poll();
        assert!(app.run_action("select.all", now));
        assert!(app.run_action("file.duplicate", now));
        assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Op { op: flit_core::provider::FileOp::Copy { items, .. }, .. }, .. } if items.len() == 10_000)));
        assert_eq!(app.running_jobs(), 1);
        app
    };
    bench(c, "duplicate_job_10k", duplicate);
    let app = duplicate();
    bench(c, "job_progress", || black_box(&app).overall_progress());
}

pub fn search(c: &mut Criterion) {
    let now = Instant::now();
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1400, 900), now);
    app.animations = false;
    app.open_search();
    let gen = app
        .drain_effects()
        .find_map(|effect| match effect {
            Effect::Search(SearchRequest::Query { gen, .. }) => Some(gen),
            _ => None,
        })
        .ok_or("query")
        .unwrap_or_else(measure::fail);
    let rows = (0..64).map(|i| SearchRow { name: format!("report-{i}.TXT").into_bytes(), dir: br"C:\bench".to_vec(), meta: Meta::default() }).collect();
    app.on_search_event(SearchEvent::Done { gen, total: 64, version: 1 }, now);
    app.on_search_event(SearchEvent::Rows { gen, from: 0, rows }, now);
    let mut gfx = Gfx::new(Mono, 1024);
    app.frame(&mut gfx, now);
    assert_eq!(app.drain_effects().filter(|e| matches!(e, Effect::TypeName(ext) if ext == b"txt")).count(), 1);
    bench(c, "frame_search_64", || {
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
}

fn inspector(name: &str, meta: Meta, data: PreviewData, now: Instant) -> (App, Gfx<Mono>) {
    let path = Location::parse(r"C:\bench").ok_or("location").unwrap_or_else(measure::fail);
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    app.animations = false;
    let mut gfx = Gfx::new(Mono, 1024);
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, path, view, out, .. }, .. } = effect {
            out.publish(snapshot(path, &[(name.encode_utf16().collect(), meta)], view, gen));
        }
    }
    app.poll();
    app.set_pane_state(PaneState { visible: true, ..Default::default() });
    assert!(app.run_action("select.all", now));
    app.frame(&mut gfx, now);
    let request = app
        .drain_effects()
        .find_map(|e| match e {
            Effect::Preview(r) if !r.details => Some(r),
            _ => None,
        })
        .ok_or("preview request")
        .unwrap_or_else(measure::fail);
    app.on_preview(request.gen, data);
    app.frame(&mut gfx, now);
    app.drain_effects().for_each(drop);
    (app, gfx)
}

pub fn inspector_props(c: &mut Criterion) {
    use flit_core::input::{Key, Mods};
    use flit_core::preview::PropGroup;

    let now = Instant::now();
    let (mut app, mut gfx) = inspector("report.docx", Meta::default(), PreviewData::Basic { poster: None, note: None }, now);
    app.on_event(&Event::Key { key: Key::Char('I'), mods: Mods { ctrl: true, ..Default::default() }, pressed: true }, now);
    app.frame(&mut gfx, now);
    let gen = app
        .drain_effects()
        .find_map(|e| match e {
            Effect::Preview(r) if r.details => Some(r.gen),
            _ => None,
        })
        .ok_or("properties request")
        .unwrap_or_else(measure::fail);
    let groups = (0..8).map(|i| PropGroup { title: format!("Group {i}"), rows: (0..20).map(|j| (format!("Property {j}"), format!("Value {i}-{j}"))).collect() }).collect();
    app.on_preview(gen, PreviewData::Props(groups));
    bench(c, "wave7_frame_props_160", || {
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
}

pub fn inspector_folder(c: &mut Criterion) {
    let mut folder = FolderSummary::default();
    for i in 0..FOLDER_ROWS {
        let stem = if i % 2 == 0 { "Документ" } else { "Report" };
        folder.add(format!("{stem} {i}.txt").as_bytes(), false, false, i as u64, 0);
    }
    let now = Instant::now();
    let (mut app, mut gfx) = inspector("docs", Meta { attrs: attr::DIR, ..Default::default() }, PreviewData::Folder(folder.finish(true)), now);
    for name in ["frame_folder", "frame_folder_filtered"] {
        if name == "frame_folder_filtered" {
            assert!(app.run_action("inspector.filter", now));
            app.on_event(&Event::Char('д'), now);
        }
        bench(c, name, || {
            app.frame(&mut gfx, now);
            black_box(&gfx.dl);
            app.drain_effects().for_each(drop);
        });
    }
}

pub fn inspector_json(c: &mut Criterion) {
    let now = Instant::now();
    let text = format!("[{}]", vec![r#"{"key":"report","count":1}"#; 50_000].join(","));
    let meta = Meta { size: text.len() as u64, ..Default::default() };
    let tree = json::parse(text.as_bytes(), b"json", || true).unwrap_or_else(measure::fail);
    let (mut app, mut gfx) = inspector("records.json", meta, PreviewData::Json(tree), now);
    bench(c, "frame_json_50k", || {
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
    assert!(app.run_action("inspector.filter", now));
    app.on_event(&Event::Char('r'), now);
    let job = app
        .drain_effects()
        .find_map(|e| match e {
            Effect::FilterJson(job) => Some(job),
            _ => None,
        })
        .ok_or("filter request")
        .unwrap_or_else(measure::fail);
    let rows = job.run().ok_or("filter cancelled").unwrap_or_else(measure::fail);
    assert_eq!(rows.len(), 100_001);
    bench(c, "json_rows_50k", || app.on_json_rows(job.gen, black_box(rows.clone())));
}

pub fn tree(c: &mut Criterion) {
    let path = Location::parse(r"C:\bench").ok_or("location").unwrap_or_else(measure::fail);
    let now = Instant::now();
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    app.animations = false;
    assert!(app.run_action("view.layout.tree", now));
    for effect in app.drain_effects() {
        if let Effect::Provider { req: ProviderRequest::List { gen, path, mut view, out, .. }, .. } = effect {
            view.tree = true;
            view.deep = true;
            let mut accept = |_: &ListingBuilder<'_>| true;
            let mut builder = ListingBuilder::new(sort::CaseMode::Insensitive, &mut accept);
            for i in 0..9900 {
                builder.push_nested(format!("file{i}").as_bytes(), Meta::default(), 0, format!("dir{}", i % 100).as_bytes());
            }
            for i in 0..100 {
                builder.push(format!("dir{i}").as_bytes(), Meta { attrs: attr::DIR, ..Default::default() });
            }
            let mut order = Vec::new();
            sort::sort(&builder.listing, &builder.keys, view, &mut order);
            out.publish(Arc::new(DirSnapshot { gen, path, listing: builder.listing, keys: builder.keys, order, view, done: true, error: None, elapsed: Default::default() }));
        }
    }
    let mut gfx = Gfx::new(Mono, 1024);
    app.frame(&mut gfx, now);
    app.drain_effects().for_each(drop);
    assert_eq!(app.tab().rows(), 100);
    bench(c, "frame_tree", || {
        app.frame(&mut gfx, now);
        black_box(&gfx.dl);
        app.drain_effects().for_each(drop);
    });
    bench(c, "tree_open_close_10k", || {
        assert!(app.run_action("select.all", now));
        assert!(app.run_action("tree.open", now));
        assert_eq!(app.tab().rows(), 10_000);
        assert!(app.run_action("select.all", now));
        assert!(app.run_action("tree.close", now));
        assert_eq!(app.tab().rows(), 100);
        app.drain_effects().for_each(drop);
    });
}

pub fn changes(c: &mut Criterion) {
    let path = Location::parse(r"C:\bench").ok_or("location").unwrap_or_else(measure::fail);
    let now = Instant::now();
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), now);
    let (tab, gen) = app
        .drain_effects()
        .find_map(|effect| {
            let Effect::Provider { req: ProviderRequest::List { tab, gen, path, view, out, .. }, .. } = effect else { return None };
            out.publish(snapshot(path, &entries(100_000), view, gen));
            Some((tab, gen))
        })
        .ok_or("list request")
        .unwrap_or_else(measure::fail);
    app.poll();
    assert_eq!(app.tab().rows(), 100_000);
    let mut changes: Vec<_> = (0..100).map(|k| DirChange { kind: ChangeKind::Modified, name: format!("Report {}.txt", k * 1000 + 4).into_bytes(), label: Label::Keep, meta: Some(Meta::default()) }).collect();
    bench(c, "watch_batch_100x100k", || {
        for event in &mut changes {
            if let Some(meta) = &mut event.meta {
                meta.modified += 1;
            }
        }
        app.on_provider_event(ProviderEvent::Changes { tab, gen, changes: changes.clone() }, now);
        assert!(app.poll());
        app.drain_effects().for_each(drop);
        assert_eq!(app.tab().rows(), 100_000);
    });
}
