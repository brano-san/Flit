use super::*;
use crate::input::{Event, Key, Mods};
use crate::listing::{DirSnapshot, Listing, Meta};
use crate::location::Location;
use crate::sort::{self, CaseMode, SortKeys};
use crate::text::{tests::Mono, FontMetrics, GlyphBitmap, GlyphKey, ShapedText};
use crate::ui::Persisted;
use std::sync::Arc;
use std::time::Duration;

fn app(size: (u32, u32)) -> App {
    fixture(size, "a.rs", 1.0)
}

fn fixture(size: (u32, u32), file: &str, scale: f32) -> App {
    listing_fixture(size, scale, [("docs", attr::DIR), (file, 0), ("b.png", 0), ("c.docx", 0)])
}

fn listing_fixture<'a>(size: (u32, u32), scale: f32, entries: impl IntoIterator<Item = (&'a str, u32)>) -> App {
    let state = Persisted { path: Location::parse(r"C:\work").unwrap(), ..Default::default() };
    let mut app = App::new(state, Vec::new(), 0, false, scale, size, Instant::now());
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for (n, attrs) in entries {
        let i = listing.push(n.as_bytes(), Meta { attrs, size: 100, modified: 1, ..Default::default() });
        keys.push(listing.name(i));
    }
    let view = t.view_spec;
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view, done: true, error: None, elapsed: Duration::from_millis(1) };
    t.slot.publish(Arc::new(snap));
    app.poll();
    app.drain_effects().for_each(drop);
    app
}

fn frame(app: &mut App) {
    app.frame(&mut Gfx::new(Mono, 2048), Instant::now());
}

fn press(app: &mut App, key: Key, mods: Mods) {
    app.on_event(&Event::Key { key, mods, pressed: true }, Instant::now());
}

fn select(app: &mut App, name: &str) {
    let v = app.tab_mut().view.as_mut().unwrap();
    let i = v.find(name.as_bytes()).unwrap();
    v.clear_selection();
    v.set_selected(i, true);
    v.focus = Some(i);
}

fn requests(app: &mut App) -> Vec<PreviewRequest> {
    app.drain_effects().filter_map(|e| if let Effect::Preview(r) = e { Some(r) } else { None }).collect()
}

const NO: Mods = Mods { ctrl: false, shift: false, alt: false };

#[test]
fn folder_filter_counts_all_matching_rows_including_those_outside_the_viewport() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "docs");
    frame(&mut a);
    let mut f = FolderSummary::default();
    for i in 0..100 {
        f.add(format!("Документ {i}.txt").as_bytes(), false, false, i, 1);
    }
    f.add(b"other.txt", false, false, 1, 0);
    f.add("ΟΣ".as_bytes(), true, false, 0, 0);
    a.on_preview(a.preview.gen, PreviewData::Folder(f.finish(true)));
    frame(&mut a);
    assert_eq!(a.preview.folder_shown, 102);
    assert!(a.run_action("inspector.filter", Instant::now()));
    a.on_event(&Event::Char('д'), Instant::now());
    frame(&mut a);
    assert_eq!(a.preview.folder_shown, 100);
    a.preview.scroll = 500.0;
    frame(&mut a);
    assert_eq!(a.preview.folder_shown, 100);
    a.on_event(&Event::Char('z'), Instant::now());
    frame(&mut a);
    assert_eq!(a.preview.folder_shown, 0);
    press(&mut a, Key::Backspace, NO);
    press(&mut a, Key::Backspace, NO);
    a.on_event(&Event::Char('ς'), Instant::now());
    frame(&mut a);
    assert_eq!(a.preview.folder_shown, 1);
    a.on_preview(a.preview.gen, PreviewData::Folder(FolderSummary::default().finish(true)));
    frame(&mut a);
    assert_eq!(a.preview.folder_shown, 0);
}

#[test]
fn a_handler_that_stops_responding_gives_way_to_flits_own_preview() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "c.docx");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Handler("{A1B2C3D4-E5F6-7890-ABCD-EF1234567890}".into()));
    a.drain_effects().for_each(drop);
    a.on_event(&Event::Hosted(HostEvent::Hung { gen: r.gen + 1, handler: "Stale".into() }), Instant::now());
    assert!(matches!(a.preview.content, Content::Handler), "a report about an earlier preview changes nothing");
    a.on_event(&Event::Hosted(HostEvent::Hung { gen: r.gen, handler: "Readest Preview Handler".into() }), Instant::now());
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Close))));
    assert!(a.tab().status_text().is_some_and(|e| e.contains("Readest Preview Handler")));
    frame(&mut a);
    let again = requests(&mut a);
    assert!(again.iter().any(|q| q.path == r.path && q.gen > r.gen), "the same file is loaded again without the handler");
}

#[test]
fn toggles_and_reserves_the_right_or_bottom_edge() {
    let mut wide = app((1200, 700));
    let list_w = wide.layout.list.w;
    press(&mut wide, Key::Space, NO);
    assert!(wide.pane_state().visible);
    let pane = wide.preview.r.pane;
    assert_eq!(pane.right(), 1200.0);
    assert_eq!(pane.bottom(), wide.layout.status.bottom());
    assert_eq!(wide.layout.status.right(), pane.x);
    assert!(wide.layout.list.w < list_w);
    let mut tall = app((700, 1200));
    press(&mut tall, Key::Space, NO);
    let pane = tall.preview.r.pane;
    assert_eq!(pane.bottom(), 1200.0);
    assert!(tall.layout.status.bottom() <= pane.y && tall.layout.list.bottom() <= tall.layout.status.y);
    press(&mut tall, Key::Space, NO);
    assert!(!tall.pane_state().visible);
    assert_eq!(tall.preview.r.pane, Rect::default());
}

#[test]
fn selection_requests_previews_and_drops_stale_results() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "a.rs");
    frame(&mut a);
    let first = requests(&mut a).pop().expect("request for a.rs");
    assert_eq!(first.path, FsPath::parse(r"C:\work\a.rs").unwrap());
    assert!(matches!(first.kind, Kind::Code(_)) && !first.details);
    frame(&mut a);
    assert!(requests(&mut a).is_empty());
    select(&mut a, "b.png");
    frame(&mut a);
    let second = requests(&mut a).pop().expect("request for b.png");
    assert_eq!(second.kind, Kind::Image);
    assert!(!first.cancel.is_current(first.gen) && second.cancel.is_current(second.gen));
    a.on_preview(first.gen, PreviewData::Doc(preview::text_doc("stale", None)));
    assert!(matches!(a.preview.content, Content::Loading));
    a.on_preview(second.gen, PreviewData::Image(Bitmap { width: 4, height: 2, rgba: vec![255; 32] }));
    let (rev, img) = a.preview_image();
    assert!(rev > 0 && img.is_some_and(|b| b.width == 4));
    frame(&mut a);
    select(&mut a, "docs");
    frame(&mut a);
    assert_eq!(requests(&mut a).pop().unwrap().kind, Kind::Folder);
    assert!(a.preview.image.is_none());
    assert!(a.preview.holding && a.preview_image().1.is_some_and(|b| b.width == 4));
    let mut f = preview::FolderSummary::default();
    f.add(b"x.txt", false, false, 5, 1);
    a.on_preview(a.preview.gen, PreviewData::Folder(f.finish(false)));
    frame(&mut a);
    assert!(!a.preview.holding && a.preview_image().1.is_none());
}

#[test]
fn the_previous_preview_is_reused_when_switching_between_two_loaded_files() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "a.rs");
    frame(&mut a);
    let text = requests(&mut a).pop().unwrap();
    a.on_preview(text.gen, PreviewData::Doc(preview::text_doc("cached text", None)));
    select(&mut a, "b.png");
    frame(&mut a);
    let image = requests(&mut a).pop().unwrap();
    a.on_preview(image.gen, PreviewData::Image(Bitmap { width: 2, height: 1, rgba: vec![255; 8] }));

    select(&mut a, "a.rs");
    frame(&mut a);
    assert!(requests(&mut a).is_empty());
    assert!(matches!(&a.preview.content, Content::Doc(d) if d.text.contains("cached text")));
    assert!(a.preview_image().1.is_none());

    select(&mut a, "b.png");
    frame(&mut a);
    assert!(requests(&mut a).is_empty());
    assert_eq!(a.preview_image().1.unwrap().rgba, vec![255; 8]);
}

#[test]
fn review_inspector_requests_a_larger_raster_after_resizing_and_switching_back() {
    let mut a = fixture((850, 580), "vector.svg", 1.0);
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "vector.svg");
    frame(&mut a);
    let original = requests(&mut a).pop().unwrap();
    a.on_preview(original.gen, PreviewData::Image(Bitmap { width: 4, height: 4, rgba: vec![255; 64] }));
    select(&mut a, "b.png");
    frame(&mut a);
    assert_eq!(requests(&mut a).len(), 1);
    a.on_event(&Event::Resized { width: 1800, height: 1100 }, Instant::now());
    frame(&mut a);
    select(&mut a, "vector.svg");
    frame(&mut a);
    let retry = requests(&mut a).pop().expect("the smaller cached preview must be replaced");
    assert_eq!(retry.path, original.path);
    assert!(retry.px > original.px);
    assert!(a.preview_image().1.is_none());
}

#[test]
fn an_expired_or_oversized_previous_preview_is_requested_again() {
    for expired in [true, false] {
        let mut a = app((1200, 700));
        a.set_pane_state(PaneState { visible: true, ..Default::default() });
        select(&mut a, "b.png");
        frame(&mut a);
        let original = requests(&mut a).pop().unwrap();
        let side = if expired { 2 } else { 2048 };
        a.on_preview(original.gen, PreviewData::Image(Bitmap { width: side, height: side, rgba: vec![255; (side * side * 4) as usize] }));
        select(&mut a, "a.rs");
        let now = Instant::now();
        let mut g = Gfx::new(Mono, 2048);
        a.frame(&mut g, now);
        assert_eq!(requests(&mut a).len(), 1);
        select(&mut a, "b.png");
        a.frame(&mut g, now + if expired { Duration::from_secs(61) } else { Duration::from_millis(16) });
        let retry = requests(&mut a).pop().unwrap();
        assert_eq!(retry.path, original.path);
        assert_ne!(retry.gen, original.gen);
    }
}

#[test]
fn inspector_source_toggles_the_current_file_and_restores_the_rendered_cache() {
    let mut a = fixture((1250, 780), "readme.md", 1.0);
    a.animations = false;
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "readme.md");
    frame(&mut a);
    let rendered = requests(&mut a).pop().unwrap();
    assert_eq!(rendered.kind, Kind::Markdown);
    let input = b"# Title\n\n**bold**";
    a.on_preview(rendered.gen, PreviewData::Doc(preview::build(rendered.kind, input)));
    frame(&mut a);
    let at = a.preview_rect(PaneHit::Source).unwrap();
    let click = |a: &mut App| {
        let r = a.preview_rect(PaneHit::Source).unwrap();
        assert_eq!(r, at);
        assert!(r.right() <= a.preview.r.title.x);
        mouse(a, (r.x + r.w / 2.0, r.y + r.h / 2.0), MouseButton::Left, 1);
        frame(a);
    };
    click(&mut a);
    let source = requests(&mut a).pop().unwrap();
    assert_eq!(source.kind, Kind::Source);
    assert!(!rendered.cancel.is_current(rendered.gen));
    a.on_preview(source.gen, PreviewData::Doc(preview::build(source.kind, input)));
    a.on_preview(rendered.gen, PreviewData::Doc(preview::text_doc("stale", None)));
    frame(&mut a);
    assert!(matches!(&a.preview.content, Content::Doc(d) if d.text.contains("**bold**")));
    assert_eq!(a.preview.source_label(), S::PreviewViewShowRendered);
    assert_eq!(a.preview_rect(PaneHit::Source), Some(at));
    assert!(a.preview_rect(PaneHit::Tool(PaneTool::Wrap)).is_some_and(|w| w.x > at.right()));
    click(&mut a);
    assert!(requests(&mut a).is_empty());
    assert!(matches!(&a.preview.content, Content::Doc(d) if d.paras[0].block == Block::Heading(1)));
    click(&mut a);
    select(&mut a, "b.png");
    frame(&mut a);
    assert_eq!(requests(&mut a).pop().unwrap().kind, Kind::Image);
    assert!(a.preview_rect(PaneHit::Source).is_none());
    select(&mut a, "readme.md");
    frame(&mut a);
    assert_eq!(requests(&mut a).pop().unwrap().kind, Kind::Markdown);
}

#[test]
fn inspector_source_replaces_svg_or_a_hosted_document_and_stays_inside_the_toolbar() {
    for (name, scale, size) in [("image.svgz", 1.5, (900, 1100)), ("text.rtf", 1.25, (1100, 475))] {
        let mut a = fixture(size, name, scale);
        a.animations = false;
        a.set_pane_state(PaneState { visible: true, right_w: MIN_RIGHT, ..Default::default() });
        a.set_inspector_at(InspectorAt::Right);
        select(&mut a, name);
        frame(&mut a);
        let gen = requests(&mut a).pop().unwrap().gen;
        let hosted = name.ends_with("rtf");
        if hosted {
            a.on_preview(gen, PreviewData::Handler("{handler}".into()));
            a.on_hosted(HostEvent::Ready { gen, ms: 1 });
        } else {
            a.on_preview(gen, PreviewData::Image(Bitmap { width: 8, height: 8, rgba: vec![0; 256] }));
        }
        frame(&mut a);
        let hit = PaneHit::Source;
        let r = a.preview_rect(hit).unwrap();
        assert!(r.y > a.preview.r.tools.y && r.bottom() < a.preview.r.tools.bottom());
        assert!(r.right() <= a.preview.r.title.x);
        mouse(&mut a, (r.x + r.w / 2.0, r.y + r.h / 2.0), MouseButton::Left, 1);
        frame(&mut a);
        let effects: Vec<_> = a.drain_effects().collect();
        assert_eq!(effects.iter().any(|e| matches!(e, Effect::Host(HostCmd::Close))), hosted);
        assert!(effects.iter().any(|e| matches!(e, Effect::Preview(q) if q.kind == Kind::Source)));
        assert!(a.preview_image().1.is_none());
    }
}

#[test]
fn inspector_source_default_survives_the_profile_and_skips_binary_files() {
    use crate::ui::settings::parse;
    let mut a = app((1200, 700));
    a.apply_doc(&parse(r#"{"windows.inspector_view":"original"}"#));
    let doc = parse(&a.export_text());
    for file in ["a.md", "a.csv", "a.Log", "a.srt", "a.vcf", "a.m3u", "a.rs", "a.json", "a.html", "a.RTF", "a.svg", "a.svgz", "a.fb2", "a.eml", "a.pdf", "a.png", "a.zip", "a.txt"] {
        let mut b = fixture((1050, 700), file, 1.25);
        b.apply_doc(&doc);
        b.set_pane_state(PaneState { visible: true, ..Default::default() });
        select(&mut b, file);
        frame(&mut b);
        let req = requests(&mut b).pop().unwrap();
        let kind = preview::kind_of(file.as_bytes());
        if matches!(file, "a.Log" | "a.srt" | "a.vcf" | "a.m3u" | "a.rs" | "a.pdf" | "a.png" | "a.zip" | "a.txt") {
            assert_eq!(req.kind, kind, "{file}");
        } else {
            assert_eq!(req.kind, Kind::Source, "{file}");
            b.on_preview(req.gen, PreviewData::Doc(preview::text_doc("source", None)));
            frame(&mut b);
            assert!(b.preview_rect(PaneHit::Source).is_some());
            assert_eq!(b.pretty_available(), file == "a.json");
            b.apply_doc(&parse(r#"{"windows.inspector_view":"rendered"}"#));
            frame(&mut b);
            assert_eq!(requests(&mut b).pop().unwrap().kind, kind, "{file}");
        }
    }
}

#[test]
fn pretty_is_requested_only_by_the_inspector_button() {
    let mut a = app((520, 790));
    a.animations = false;
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    a.settings.opts.inspector_source = true;
    add_file(&mut a, "data.json");
    select(&mut a, "data.json");
    frame(&mut a);
    let raw = requests(&mut a).pop().unwrap();
    a.on_preview(raw.gen, PreviewData::Doc(preview::text_doc(r#"{"n":1}"#, None)));
    frame(&mut a);
    assert!(a.preview_rect(PaneHit::Pretty).is_none());
    let body = a.preview.r.body;
    mouse(&mut a, (body.x + 5.0, body.y + 5.0), MouseButton::Left, 1);
    frame(&mut a);
    let r = a.preview_rect(PaneHit::Pretty).expect("formatting is available");
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::PrettyPreview(_))));
    mouse(&mut a, (r.x + r.w / 2.0, r.y + r.h / 2.0), MouseButton::Left, 1);
    let job = a
        .drain_effects()
        .find_map(|e| match e {
            Effect::PrettyPreview(r) => Some(r),
            _ => None,
        })
        .unwrap();
    assert_eq!(job.path, raw.path);
    select(&mut a, "a.rs");
    frame(&mut a);
    assert!(!job.cancel.is_current(job.gen));
    a.on_pretty(job.gen, Ok(preview::text_doc("formatted", None)));
    assert!(matches!(a.preview.content, Content::Loading));
    assert!(a.preview_rect(PaneHit::Pretty).is_none());
}

#[test]
fn returning_to_a_pretty_preview_keeps_the_formatted_document_and_its_original() {
    let mut a = app((1000, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    a.settings.opts.inspector_source = true;
    add_file(&mut a, "data.json");
    select(&mut a, "data.json");
    frame(&mut a);
    let job = requests(&mut a).pop().unwrap();
    a.on_preview(job.gen, PreviewData::Doc(preview::text_doc(r#"{"n":1}"#, None)));
    frame(&mut a);
    a.preview_click(PaneHit::Pretty);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::PrettyPreview(_))));
    a.on_pretty(job.gen, Ok(preview::text_doc("{\n  \"n\": 1\n}", None)));
    select(&mut a, "a.rs");
    frame(&mut a);
    assert_eq!(requests(&mut a).len(), 1);
    select(&mut a, "data.json");
    frame(&mut a);
    assert!(requests(&mut a).is_empty());
    assert!(matches!(&a.preview.content, Content::Doc(doc) if doc.paras.len() == 3));
    a.preview_click(PaneHit::Pretty);
    assert!(matches!(&a.preview.content, Content::Doc(doc) if doc.paras.len() == 1));
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::PrettyPreview(_))));
}

#[test]
fn svg_background_dropdown_applies_only_the_chosen_option_without_reloading() {
    let mut a = app((520, 790));
    a.animations = false;
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    add_file(&mut a, "icon.svg");
    select(&mut a, "icon.svg");
    frame(&mut a);
    let req = requests(&mut a).pop().unwrap();
    assert_eq!(req.kind, preview::kind_of(b"icon.svg"));
    assert_ne!(req.kind, Kind::Image);
    assert!(super::super::has_thumbnail(b"SVG"));
    assert!(super::super::has_thumbnail(b"SVGZ"));
    assert!(super::super::has_thumbnail(b"DNG"));
    a.on_preview(req.gen, PreviewData::Image(Bitmap { width: 8, height: 8, rgba: vec![0; 256] }));
    frame(&mut a);
    assert!(a.preview_rect(PaneHit::SvgBackground).is_none());
    let body = a.preview.r.body;
    mouse(&mut a, (body.x + 5.0, body.y + 5.0), MouseButton::Left, 1);
    frame(&mut a);
    let rev = a.preview_image().0;
    let hit = PaneHit::SvgBackground;
    let mut current = preview::SvgBackground::Checker;
    let r = a.preview_rect(hit).unwrap();
    mouse(&mut a, (r.x + r.w / 2.0, r.y + r.h / 2.0), MouseButton::Left, 1);
    assert!(a.menu_open_from(Hit::Preview(hit)));
    frame(&mut a);
    press(&mut a, Key::Escape, NO);
    assert!(!a.own_menu_open());
    assert_eq!(a.settings.opts.svg_background, current);

    for (keys, bg) in [(&[Key::End][..], preview::SvgBackground::Black), (&[Key::Home, Key::Down][..], preview::SvgBackground::White), (&[Key::Home][..], preview::SvgBackground::Checker)] {
        let r = a.preview_rect(hit).unwrap();
        mouse(&mut a, (r.x + r.w / 2.0, r.y + r.h / 2.0), MouseButton::Left, 1);
        assert!(a.menu_open_from(Hit::Preview(hit)));
        assert_eq!(a.settings.opts.svg_background, current);
        frame(&mut a);
        for &key in keys {
            press(&mut a, key, NO);
        }
        press(&mut a, Key::Enter, NO);
        frame(&mut a);
        assert!(!a.own_menu_open());
        assert_eq!(a.settings.opts.svg_background, bg);
        assert_eq!(a.preview_image().0, rev);
        assert!(requests(&mut a).is_empty());
        current = bg;
    }
}

#[test]
fn review_preview_controls_follow_the_animated_inspector_footer() {
    for (name, image) in [("test.json", false), ("test.yaml", false), ("test.toml", false), ("test.xml", false), ("test.svg", true)] {
        let mut a = app((600, 790));
        a.animations = true;
        a.settings.opts.inspector_source = name == "test.json";
        a.set_pane_state(PaneState { visible: true, ..Default::default() });
        add_file(&mut a, name);
        select(&mut a, name);
        frame(&mut a);
        let req = requests(&mut a).pop().unwrap();
        let data = if image { PreviewData::Image(Bitmap { width: 4, height: 4, rgba: vec![255; 64] }) } else { PreviewData::Doc(preview::text_doc("root", None)) };
        let hit = if image { PaneHit::SvgBackground } else { PaneHit::Pretty };
        a.on_preview(req.gen, data);

        let mut g = Gfx::new(Mono, 2048);
        let start = Instant::now() + Duration::from_secs(1);
        a.frame(&mut g, start);
        assert!(a.preview_rect(hit).is_none(), "{name}");
        a.focus = Focus::Preview;
        a.frame(&mut g, start);
        let span = crate::ui::panels::SPLIT;
        assert_eq!(a.preview.foot_slide.value(start, span), 0.0, "{name}");
        assert!(a.preview.foot_slide.target() > 0.0, "{name}");
        a.frame(&mut g, start + span);
        assert!(a.preview_rect(hit).is_some(), "{name}");
        a.focus = Focus::List;
        a.frame(&mut g, start + span);
        assert!(a.preview.foot_slide.value(start + span, span) > 0.0, "{name}");
        a.frame(&mut g, start + span * 2);
        assert!(a.preview_rect(hit).is_none(), "{name}");
    }
}

#[test]
fn a_pdf_requests_visible_pages_and_cancels_pages_scrolled_out_of_view() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    add_file(&mut a, "paper.pdf");
    select(&mut a, "paper.pdf");
    frame(&mut a);
    let initial = requests(&mut a).pop().unwrap();
    let mut pages = vec![None; 10];
    pages[0] = Some(preview::pdf::Size { width: 300.0, height: 500.0 });
    a.on_preview(initial.gen, PreviewData::Pdf(preview::pdf::Document { pages, ..Default::default() }));
    frame(&mut a);
    let get_pages = |a: &mut App| {
        a.drain_effects()
            .filter_map(|e| match e {
                Effect::PreviewPdfPage { req, page, .. } => Some((page, req)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let first = get_pages(&mut a);
    assert!(!first.is_empty() && first.iter().all(|(page, _)| *page == 1));
    a.scroll_preview(-50.0);
    frame(&mut a);
    let visible = get_pages(&mut a);
    assert!(!visible.is_empty());
    assert!(visible.iter().all(|(page, _)| *page > 1));
    assert!(!first[0].1.cancel.is_current(first[0].1.gen));
    let extent = a.preview.extent;
    let mut g = Gfx::new(Mono, 2048);
    let (page, req) = &visible[0];
    a.on_pdf_page(&mut g, req.gen, *page, Some(Bitmap { width: 16, height: 8, rgba: vec![255; 512] }));
    a.frame(&mut g, Instant::now());
    assert!(a.preview.extent < extent, "the missing geometry is measured from the rendered page");
}

#[test]
fn properties_card_details_and_many_items() {
    let mut a = app((1200, 700));
    press(&mut a, Key::Space, NO);
    select(&mut a, "c.docx");
    frame(&mut a);
    assert!(requests(&mut a).iter().all(|r| !r.details));
    press(&mut a, Key::Char('I'), Mods { ctrl: true, ..Mods::default() });
    assert!(a.preview.look.card && a.pane_state().details);
    frame(&mut a);
    let r = requests(&mut a).into_iter().find(|r| r.details).expect("properties request");
    a.on_preview(r.gen, PreviewData::Props(vec![preview::PropGroup { title: "Document".into(), rows: vec![("Pages".into(), "3".into())] }]));
    assert_eq!(a.preview.props.len(), 1);
    frame(&mut a);
    assert!(a.preview.card_extent > 0.0);
    frame(&mut a);
    assert_eq!(a.preview.props[0].rows[0].1, "3");
    a.preview_click(PaneHit::CardClose);
    assert!(!a.preview.look.card);
    press(&mut a, Key::Char('A'), Mods { ctrl: true, ..Mods::default() });
    frame(&mut a);
    assert_eq!(a.preview.subject.as_ref().unwrap().many, Some((4, 300)));
    assert_eq!(a.preview.subject.as_ref().unwrap().title, "1 Folder, 3 Files");
    assert!(a.preview.types.len() >= 3);
    a.preview_click(PaneHit::Title);
    frame(&mut a);
    let b = a.preview.r.button;
    a.on_event(&Event::MouseDown { x: b.x + 2.0, y: b.y + 2.0, button: crate::input::MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseUp { x: b.x + 2.0, y: b.y + 2.0, button: crate::input::MouseButton::Left }, Instant::now());
    assert_eq!(a.asking(), Some("properties"));
    assert!(a.drain_effects().all(|e| !matches!(e, Effect::Properties(_))));
}

#[test]
fn inspector_commands_change_the_look_and_layout() {
    let mut a = app((1200, 700));
    assert!(!a.available("inspector.wrap"));
    press(&mut a, Key::Space, NO);
    select(&mut a, "a.rs");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(
        r.gen,
        PreviewData::Doc(preview::text_doc(
            "one
two  words
three",
            None,
        )),
    );
    frame(&mut a);
    for id in ["inspector.wrap", "inspector.line_numbers", "inspector.whitespace", "inspector.filter", "inspector.zoom_in", "inspector.layout"] {
        assert!(a.available(id), "{id}");
    }
    assert!(!a.available("inspector.grid") && !a.available("inspector.scale"));
    let (lines, spaces) = (a.preview.look.lines, a.preview.look.spaces);
    assert!(a.run_action("inspector.line_numbers", Instant::now()));
    assert!(a.run_action("inspector.whitespace", Instant::now()));
    assert_eq!((a.preview.look.lines, a.preview.look.spaces), (!lines, !spaces));
    let size = a.settings.opts.inspector_size;
    assert!(a.run_action("inspector.zoom_in", Instant::now()));
    assert_eq!(a.settings.opts.inspector_size, size + 1);
    assert!(a.run_action("inspector.zoom_out", Instant::now()));
    assert_eq!(a.settings.opts.inspector_size, size);
    assert!(a.run_action("inspector.filter", Instant::now()));
    assert!(a.inspector_field_focused());
    a.on_event(&Event::Char('t'), Instant::now());
    a.on_event(&Event::Char('w'), Instant::now());
    frame(&mut a);
    assert_eq!(a.preview.doc.as_ref().map(|d| d.shown), Some(1));
    press(&mut a, Key::Escape, NO);
    assert!(!a.inspector_field_focused());
    assert!(a.inspector_right());
    assert!(a.run_action("inspector.layout", Instant::now()));
    assert_eq!(a.preview.look.at, InspectorAt::Below);
    frame(&mut a);
    assert!(!a.inspector_right() && a.preview.r.pane.y > a.layout.status.y);
    select(&mut a, "b.png");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Image(Bitmap { width: 40, height: 20, rgba: vec![255; 3200] }));
    frame(&mut a);
    assert!(a.available("inspector.grid") && a.available("inspector.scale") && !a.available("inspector.wrap"));
    assert_eq!(a.preview.look.scale, Scale::Fit);
    assert!(a.run_action("inspector.scale", Instant::now()));
    assert_eq!(a.preview.look.scale, Scale::Original);
    assert!(a.run_action("inspector.zoom_in", Instant::now()));
    assert_eq!(a.preview.look.scale, Scale::Custom);
    assert!(a.preview.look.zoom > 1.0);
    let grid = a.preview.look.grid;
    assert!(a.run_action("inspector.grid", Instant::now()));
    assert_eq!(a.preview.look.grid, !grid);
    assert_eq!(image_factor(Scale::Original, 3.0, (40.0, 20.0), (10.0, 10.0)), 1.0);
    assert_eq!(image_factor(Scale::Fit, 3.0, (40.0, 20.0), (20.0, 20.0)), 0.5);
    assert_eq!(image_factor(Scale::Fit, 3.0, (4.0, 2.0), (20.0, 20.0)), 1.0);
    assert_eq!(image_factor(Scale::Custom, 3.0, (4.0, 2.0), (20.0, 20.0)), 3.0);
    press(&mut a, Key::Char('W'), Mods { ctrl: true, ..Mods::default() });
}

#[test]
fn hosted_previews_follow_the_subject() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "c.docx");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Handler("{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}".into()));
    let show = a.drain_effects().find_map(|e| if let Effect::Host(HostCmd::Show { gen, what, rect, .. }) = e { Some((gen, what, rect)) } else { None });
    assert_eq!(show, Some((r.gen, Hosted::Handler("{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}".into()), Some(a.preview.r.body))), "the handler is sized to the pane while it stays hidden");
    frame(&mut a);
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Place(Some(_))))), "a handler that is still opening leaves the pane to the file's basic details");
    assert!(a.preview.extent > ICON_PX * a.scale, "the icon, name, size and date show while the handler opens");
    a.on_event(&Event::Hosted(HostEvent::Ready { gen: r.gen, ms: 5 }), Instant::now());
    frame(&mut a);
    let placed = a.drain_effects().find_map(|e| if let Effect::Host(HostCmd::Place(p)) = e { Some(p) } else { None });
    let (body, canvas) = (a.preview.r.body, a.preview.canvas());
    assert_eq!(placed, Some(Some(canvas)), "the document sits below its header");
    assert!(canvas.y > body.y && canvas.bottom() == body.bottom());
    a.on_preview(r.gen, PreviewData::Facts { poster: None, groups: vec![preview::PropGroup { title: String::new(), rows: vec![("Authors".into(), "Ann".into()), ("Pages".into(), "3".into()), ("Comments".into(), String::new())] }] });
    frame(&mut a);
    let summary = a.preview.visual.as_ref().expect("a document has a header like a video");
    assert!(summary.contains("Authors", "Ann") && summary.contains("Pages", "3") && !summary.contains("Comments", ""));
    let lower = a.drain_effects().find_map(|e| if let Effect::Host(HostCmd::Place(p)) = e { p } else { None }).expect("the document moves down when the header grows");
    assert!(lower.y > canvas.y && lower == a.preview.canvas());
    a.open_palette();
    frame(&mut a);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Place(None)))));
    a.close_palette();
    a.on_event(&Event::Hosted(HostEvent::Failed { gen: r.gen, message: "no handler".into() }), Instant::now());
    assert!(matches!(&a.preview.content, Content::Basic(Some(preview::Note::Message(m))) if m == "no handler"));
    select(&mut a, "a.rs");
    frame(&mut a);
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Close))));
}

#[test]
fn media_controls_send_commands() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, volume: 0.5, ..Default::default() });
    select(&mut a, "b.png");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Media { video: true, poster: None });
    a.drain_effects().for_each(drop);
    a.on_event(&Event::Hosted(HostEvent::Media { gen: r.gen, position: 5.0, duration: 10.0, playing: false }), Instant::now());
    frame(&mut a);
    a.preview_click(PaneHit::Play);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Media(MediaCmd::Play)))));
    frame(&mut a);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Place(Some(_))))));
    let v = a.preview.r.volume;
    a.preview_mouse_down(PaneHit::Volume, (v.right(), v.y), MouseButton::Left, 1, Instant::now());
    assert_eq!(a.pane_state().volume, 1.0);
    select(&mut a, "a.rs");
    frame(&mut a);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Close))));
}

fn shown_media(a: &mut App, name: &str, video: bool) -> u64 {
    select(a, name);
    frame(a);
    let r = requests(a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Media { video, poster: Some(Bitmap { width: 2, height: 2, rgba: vec![9; 16] }) });
    a.preview_click(PaneHit::Play);
    frame(a);
    r.gen
}

fn add_file(a: &mut App, name: &str) {
    use crate::listing::{ChangeKind, DirChange, Label};
    a.tab_mut().view.as_mut().unwrap().apply(&DirChange { label: Label::Keep, name: name.into(), kind: ChangeKind::Added, meta: Some(Meta::default()) });
}

#[test]
fn media_stays_in_place_when_focus_enters_and_leaves_the_preview() {
    let split = super::super::panels::SPLIT;
    for (name, video, size) in [("movie.mp4", true, (1200, 700)), ("song.mp3", false, (700, 1200))] {
        let mut a = app(size);
        add_file(&mut a, name);
        a.set_pane_state(PaneState { visible: true, ..Default::default() });
        shown_media(&mut a, name, video);
        let placement = a.drain_effects().find_map(|e| if let Effect::Host(HostCmd::Place(rect)) = e { Some(rect) } else { None });
        assert_eq!(placement, video.then_some(Some(a.preview.r.media)));
        let mut g = Gfx::new(Mono, 2048);
        let geometry = |a: &App, g: &Gfx<Mono>| {
            let r = a.preview.r;
            let image = g.dl.instances.iter().find(|i| i.kind == crate::render::kind::PREVIEW).unwrap();
            (r.media, image.rect, r.play, r.seek, r.volume)
        };
        a.frame(&mut g, Instant::now());
        assert_ne!(a.focus, Focus::Preview);
        let before = geometry(&a, &g);
        let r = a.preview.r;
        assert!(r.play.h > 0.0 && r.seek.w > 0.0 && r.volume.w > 0.0);
        mouse(&mut a, (r.body.x + 2.0, r.play.y - 2.0), MouseButton::Left, 1);
        assert_eq!(a.focus, Focus::Preview);
        for focused in [true, false] {
            let now = a.clock();
            if !focused {
                press(&mut a, Key::Tab, NO);
                assert_ne!(a.focus, Focus::Preview);
            }
            for dt in [Duration::ZERO, split / 2, split * 2] {
                a.frame(&mut g, now + dt);
                assert_eq!(geometry(&a, &g), before, "{name}, focus={focused}, elapsed={dt:?}");
                assert_eq!(a.preview.r.foot.h, 0.0);
                assert!(a.drain_effects().all(|e| !matches!(e, Effect::Host(HostCmd::Place(_)))));
            }
        }
    }
}

#[test]
fn a_video_poster_fills_the_area_the_video_will_play_in() {
    let mut a = app((1200, 700));
    add_file(&mut a, "movie.mp4");
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "movie.mp4");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Media { video: true, poster: Some(Bitmap { width: 16, height: 9, rgba: vec![9; 16 * 9 * 4] }) });
    let mut g = Gfx::new(Mono, 2048);
    a.frame(&mut g, Instant::now());
    let media = a.preview.r.media;
    let poster = g.dl.instances.iter().find(|i| i.kind == crate::render::kind::PREVIEW).unwrap().rect;
    assert!(poster[2] == media.w || poster[3] == media.h, "{poster:?} in {media:?}");
    assert!(g.dl.instances.iter().any(|i| i.rect == [media.x, media.y, media.w, media.h] && i.kind != crate::render::kind::PREVIEW), "the bars around it are as black as while it plays");
}

#[test]
fn a_playing_video_stays_in_sight_around_the_card_and_a_click_elsewhere_closes_the_card() {
    let mut a = app((1200, 700));
    add_file(&mut a, "movie.mp4");
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    shown_media(&mut a, "movie.mp4", true);
    frame(&mut a);
    a.drain_effects().for_each(drop);
    let title = a.preview.r.title;
    mouse(&mut a, (title.x + title.w / 2.0, title.y + title.h / 2.0), MouseButton::Left, 1);
    assert!(a.preview.look.card, "the title opens the card");
    frame(&mut a);
    let opened: Vec<_> = a.drain_effects().collect();
    assert!(!opened.iter().any(|e| matches!(e, Effect::Host(HostCmd::Place(None)))), "the video keeps playing in sight");
    let hole = opened.iter().find_map(|e| if let Effect::Host(HostCmd::Hole(h)) = e { *h } else { None }).expect("the card is cut out of the video window");
    let card = a.preview.r.card;
    assert!(hole.x < card.x && hole.y < card.y && hole.right() > card.right() && hole.bottom() > card.bottom(), "the card and its shadow are left uncovered");
    mouse(&mut a, (card.x + card.w / 2.0, card.y + card.h / 2.0), MouseButton::Left, 1);
    assert!(a.preview.look.card, "a click inside the card keeps it");
    mouse(&mut a, (title.x + title.w / 2.0, title.y + title.h / 2.0), MouseButton::Left, 1);
    assert!(!a.preview.look.card, "the title closes the card again");
    mouse(&mut a, (title.x + title.w / 2.0, title.y + title.h / 2.0), MouseButton::Left, 1);
    frame(&mut a);
    a.drain_effects().for_each(drop);
    let (media, playing) = (a.preview.r.media, a.preview.media.playing);
    mouse(&mut a, (media.x + 4.0, media.y + 4.0), MouseButton::Left, 1);
    assert!(!a.preview.look.card, "a click on the video beside the card closes it");
    assert_eq!(a.preview.media.playing, playing, "and does nothing else");
    frame(&mut a);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Hole(None)))), "the whole video shows again");
    mouse(&mut a, (title.x + title.w / 2.0, title.y + title.h / 2.0), MouseButton::Left, 1);
    frame(&mut a);
    let pane = a.preview.r.pane;
    mouse(&mut a, (pane.x - 150.0, pane.y + pane.h / 2.0), MouseButton::Left, 1);
    assert!(!a.preview.look.card, "a click in the file list closes the card too");
}

#[test]
fn media_loaded_while_the_footer_is_sliding_uses_the_full_preview_immediately() {
    let mut a = text_preview((1200, 700), "alpha");
    let body = a.preview.r.body;
    mouse(&mut a, (body.x + 5.0, body.y + 5.0), MouseButton::Left, 1);
    let now = Instant::now();
    let split = super::super::panels::SPLIT;
    let mut g = Gfx::new(Mono, 2048);
    a.frame(&mut g, now);
    a.frame(&mut g, now + split * 2);
    assert!(a.preview.r.foot.h > 0.0);
    press(&mut a, Key::Tab, NO);
    add_file(&mut a, "movie.mp4");
    select(&mut a, "movie.mp4");
    a.frame(&mut g, now + split * 2);
    let gen = requests(&mut a).pop().unwrap().gen;
    a.frame(&mut g, now + split * 2 + split / 2);
    assert!(a.preview.r.foot.h > 0.0);
    a.on_preview(gen, PreviewData::Media { video: true, poster: None });
    a.frame(&mut g, now + split * 2 + split / 2);
    assert_eq!(a.preview.r.foot.h, 0.0);
    assert_eq!(a.preview.r.body, body);
}

fn video_frame(width: u32) -> Bitmap {
    Bitmap { width, height: 4, rgba: vec![255; width as usize * 16] }
}

#[test]
fn a_playing_video_shows_each_new_frame_in_place_of_the_poster() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    let gen = shown_media(&mut a, "b.png", true);
    let (poster_rev, poster) = a.preview_image();
    assert_eq!(poster.map(|b| b.width), Some(2));
    let frames = preview::Frames::default();
    assert!(frames.put(gen, video_frame(8)));
    a.on_event(&Event::Hosted(HostEvent::Frame(frames.clone())), Instant::now());
    let (rev, shown) = a.preview_image();
    assert!(rev > poster_rev && shown.is_some_and(|b| b.width == 8), "the first frame replaces the poster");
    assert!(frames.put(gen, video_frame(12)));
    assert!(!frames.put(gen, video_frame(16)), "a frame not shown yet is replaced, not queued");
    a.on_event(&Event::Hosted(HostEvent::Frame(frames.clone())), Instant::now());
    assert_eq!(a.preview_image().1.map(|b| b.width), Some(16), "only the newest frame is shown");
    let rev = a.preview_image().0;
    a.on_event(&Event::Hosted(HostEvent::Frame(frames.clone())), Instant::now());
    assert_eq!(a.preview_image().0, rev, "a wake-up without a new frame uploads nothing");
    press(&mut a, Key::Space, NO);
    frame(&mut a);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Close))), "closing the pane stops the player");
    frames.put(gen, video_frame(20));
    a.on_event(&Event::Hosted(HostEvent::Frame(frames.clone())), Instant::now());
    assert!(a.preview_image().1.is_none_or(|b| b.width != 20), "a frame drawn while the player stops is not shown");
}

#[test]
fn frames_of_a_file_left_behind_or_of_audio_never_reach_the_preview() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    let old = shown_media(&mut a, "b.png", true);
    let frames = preview::Frames::default();
    frames.put(old, video_frame(8));
    let new = shown_media(&mut a, "c.docx", true);
    assert_ne!(old, new);
    let before = a.preview_image().0;
    a.on_event(&Event::Hosted(HostEvent::Frame(frames.clone())), Instant::now());
    assert_eq!(a.preview_image().0, before, "a late frame of the previous video is dropped");
    assert_eq!(a.preview_image().1.map(|b| b.width), Some(2), "the new file keeps its poster");
    assert!(frames.take().is_none(), "the dropped frame does not stay in memory");
    let audio = shown_media(&mut a, "a.rs", false);
    frames.put(audio, video_frame(8));
    a.on_event(&Event::Hosted(HostEvent::Frame(frames.clone())), Instant::now());
    assert_eq!(a.preview_image().1.map(|b| b.width), Some(2), "audio keeps its cover");
}

#[test]
fn quick_view_opens_the_selection_or_peeks_with_the_pane() {
    let mut a = app((1200, 700));
    select(&mut a, "a.rs");
    a.on_event(&Event::Char(' '), Instant::now());
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::QuickView(_))), "Space toggles the Inspector, not Quick View");
    assert!(a.run_action("item.quick_view", Instant::now()));
    let path = a.drain_effects().find_map(|e| if let Effect::QuickView(p) = e { Some(p) } else { None });
    assert_eq!(path, Some(FsPath::parse(r"C:\work\a.rs").unwrap()));
    a.on_quick_view(true);
    assert!(!a.pane_state().visible);
    a.on_quick_view(false);
    assert!(a.pane_state().visible && !a.pane_state().details);
    a.on_quick_view(false);
    assert!(!a.pane_state().visible);
    a.on_event(&Event::Char('b'), Instant::now());
    a.on_event(&Event::Char(' '), Instant::now());
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::QuickView(_))));
}

#[test]
fn state_is_sanitized() {
    let s = PaneState { visible: true, details: true, right_w: f32::NAN, bottom_h: 5.0, volume: 3.0 }.sanitized();
    assert_eq!(s, PaneState { visible: true, details: true, ..Default::default() });
}

#[test]
fn documents_wrap_to_the_pane_width() {
    let mut g = Gfx::new(Mono, 1024);
    let mut widths = FxHashMap::default();
    let d = preview::text_doc("aaaa bbbb cccc\nverylongwordthatbreaks", None);
    let lay = layout_doc(&mut g, &d, (95.0, 0.0), (1.0, 12.5), &mut widths, true, "");
    let lines: Vec<String> = lay.lines.iter().map(|l| lay.pieces[l.pieces.start as usize..l.pieces.end as usize].iter().map(|p| &d.text[p.start as usize..p.end as usize]).collect()).collect();
    assert_eq!(lines, ["aaaa bbbb ", "cccc", "verylongw", "ordthatbr", "eaks"]);
    let code = preview::text_doc("fn main() { let x = 1; }", Some(preview::syntax::by_ext("rs").unwrap()));
    assert_eq!(layout_doc(&mut g, &code, (50.0, 0.0), (1.0, 12.5), &mut widths, false, "").lines.len(), 1);
    let lay = layout_doc(&mut g, &d, (95.0, 0.0), (1.0, 12.5), &mut widths, false, "long");
    assert_eq!((lay.shown, lay.lines.len(), lay.lines[0].num), (1, 1, 2));
    let md = preview::markdown_doc("# Title\n\nbody text here");
    let lay = layout_doc(&mut g, &md, (400.0, 0.0), (1.0, 12.5), &mut widths, true, "");
    assert_eq!(lay.lines.len(), 2);
    assert!(lay.lines[0].h > 0.0 && lay.height > lay.lines[1].y);
}

#[test]
fn markdown_tables_wrap_cells_inside_the_pane_and_paint_the_header() {
    let mut a = app((900, 600));
    let d = preview::markdown_doc("| L | C | R |\n|:---|:---:|---:|\n| ab | ABCDEFGHIJKLMNO | 1234 |\n\nafter");
    assert!(line_matches(&d, 0, "fghij"));
    assert!(!line_matches(&d, 0, "lcr"));
    let wide = layout_doc(&mut Gfx::new(Mono, 1024), &d, (400.0, 0.0), (1.0, 12.5), &mut FxHashMap::default(), true, "");
    let header = &wide.pieces[0..3];
    let values = &wide.pieces[3..6];
    assert_eq!(header[0].x, values[0].x);
    assert_eq!(header[1].x, values[1].x + 70.0);
    assert_eq!(header[2].x, values[2].x + 30.0);
    a.preview.content = Content::Doc(d);
    a.preview.r.body = Rect::new(20.0, 10.0, 100.0, 500.0);
    for theme in [crate::theme::LIGHT, crate::theme::DARK] {
        let mut g = Gfx::new(Mono, 1024);
        let h = a.draw_doc(&mut g, &theme);
        let lay = a.preview.doc.as_ref().unwrap();
        let Content::Doc(d) = &a.preview.content else { unreachable!() };
        let mut center = String::new();
        let mut center_lines = 0;
        for l in &lay.lines {
            for p in &lay.pieces[l.pieces.start as usize..l.pieces.end as usize] {
                let s = &d.text[p.start as usize..p.end as usize];
                assert!(p.x >= 0.0 && p.x + s.chars().count() as f32 * 10.0 <= 100.01, "{s} at {}", p.x);
                if "ABCDEFGHIJKLMNO".contains(s) && l.y > 0.0 {
                    center.push_str(s);
                    center_lines += 1;
                }
            }
        }
        assert_eq!(center, "ABCDEFGHIJKLMNO");
        assert!(center_lines > 1);
        assert!(h > lay.lines.last().unwrap().y && lay.lines.last().unwrap().para == 1);
        let solids: Vec<_> = g.dl.instances.iter().filter(|i| i.kind == crate::render::kind::SOLID).collect();
        assert!(solids.iter().any(|i| i.color == theme.hover.0));
        assert!(solids.iter().any(|i| i.color == theme.separator.0 && i.rect[2] > i.rect[3]));
        assert!(solids.iter().any(|i| i.color == theme.separator.0 && i.rect[2] < i.rect[3]));
    }
}

#[test]
fn markdown_table_headers_stay_whole_when_each_word_can_fit() {
    let d = preview::markdown_doc("Name | Progress | Score\n--- | :---: | ---:\nParser | Wrapped content with words that span multiple lines | 123");
    let lay = layout_doc(&mut Gfx::new(Mono, 1024), &d, (320.0, 0.0), (1.0, 12.5), &mut FxHashMap::default(), true, "");
    let header: Vec<_> = lay.pieces[lay.lines[0].pieces.start as usize..lay.lines[0].pieces.end as usize].iter().map(|p| &d.text[p.start as usize..p.end as usize]).collect();
    assert_eq!(header, ["Name", "Progress", "Score"]);
    assert!(lay.lines.len() > 2);
}

#[test]
fn markdown_tables_keep_every_column_visible_when_only_one_glyph_fits() {
    let mut g = Gfx::new(Mono, 1024);
    let d = preview::markdown_doc("A|B|C\n---|---|---\nx|y|z");
    let lay = layout_doc(&mut g, &d, (10.0, 0.0), (1.0, 12.5), &mut FxHashMap::default(), true, "");
    let lines: Vec<_> = lay
        .lines
        .iter()
        .map(|l| {
            let pieces = &lay.pieces[l.pieces.start as usize..l.pieces.end as usize];
            assert_eq!(pieces.len(), 1);
            let piece = &pieces[0];
            assert_eq!(piece.x, 0.0);
            &d.text[piece.start as usize..piece.end as usize]
        })
        .collect();
    assert_eq!(lines, ["A", "x", "B", "y", "C", "z"]);
}

#[test]
fn markdown_hard_breaks_start_new_visual_lines_in_the_same_paragraph() {
    let mut g = Gfx::new(Mono, 512);
    let d = preview::markdown_doc("one  \ntwo\\\n**three**");
    let lay = layout_doc(&mut g, &d, (400.0, 0.0), (1.0, 12.5), &mut FxHashMap::default(), true, "");
    let lines: Vec<String> = lay
        .lines
        .iter()
        .map(|l| {
            assert_eq!(l.para, 0);
            lay.pieces[l.pieces.start as usize..l.pieces.end as usize].iter().map(|p| &d.text[p.start as usize..p.end as usize]).collect()
        })
        .collect();
    assert_eq!(lines, ["one", "two", "three"]);
}

#[test]
fn details_tab_shows_and_edits_the_selection_tags() {
    use crate::tags::{TagRequest, TagStore, Tags, COLORS};
    let mut a = app((1200, 700));
    let mut store = TagStore { tags: Vec::new(), files: Default::default() };
    store.add("Work", COLORS[0].1).unwrap();
    store.add("Old", COLORS[1].1).unwrap();
    a.set_tags(Arc::new(Tags::new(1, &store, &Default::default())));
    a.set_pane_state(PaneState { visible: true, details: true, ..Default::default() });
    select(&mut a, "a.rs");
    frame(&mut a);
    let chips: Vec<PaneHit> = a.preview.chips.iter().map(|c| c.1).collect();
    assert_eq!(chips, [PaneHit::Tag(0), PaneHit::Tag(1), PaneHit::NewTag]);
    a.set_tags_enabled(false);
    frame(&mut a);
    assert!(a.preview.chips.is_empty());
    a.set_tags_enabled(true);
    frame(&mut a);
    assert_eq!(a.preview.chips.len(), 3);
    a.drain_effects().for_each(drop);
    let click = |a: &mut App, k: usize| {
        let r = a.preview.chips[k].0;
        a.on_event(&Event::MouseDown { x: r.x + 4.0, y: r.y + 4.0, button: crate::input::MouseButton::Left, clicks: 1 }, Instant::now());
        a.on_event(&Event::MouseUp { x: r.x + 4.0, y: r.y + 4.0, button: crate::input::MouseButton::Left }, Instant::now());
    };
    click(&mut a, 1);
    let set: Vec<TagRequest> = a.drain_effects().filter_map(|e| if let Effect::Tags(r) = e { Some(r) } else { None }).collect();
    assert_eq!(set, [TagRequest::Set { items: vec![FsPath::parse(r"C:\work\a.rs").unwrap()], tag: 1, on: true }]);
    click(&mut a, 2);
    assert!(a.nav.palette.is_some());
    a.nav.palette = None;
    a.tab_mut().view.as_mut().unwrap().clear_selection();
    frame(&mut a);
    assert!(a.preview.chips.is_empty());
}

#[test]
fn volumes_of_unknown_size_show_no_size_instead_of_zero_bytes() {
    let mut app = App::new(Persisted { path: Location::computer(), ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now());
    let share = crate::ui::Drive { path: crate::path::FsPath::parse(r"Z:\").unwrap(), label: "Share (Z:)".into(), total: 0, free: 0, file_system: String::new(), removable: false, unmounted: false, kind: None, remote: Some(r"\\srv\s".into()) };
    let fixed = crate::ui::Drive { path: crate::path::FsPath::parse(r"C:\").unwrap(), label: "C".into(), total: 1000, free: 400, file_system: String::new(), removable: false, unmounted: false, kind: None, remote: None };
    app.set_places(Arc::new(crate::ui::Places { drives: vec![fixed, share], ..Default::default() }));
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for (n, attrs, size) in [("C:", attr::DIR | attr::VOLUME | attr::SIZE_KNOWN, 1000), ("Ubuntu-22.04", attr::DIR | attr::VOLUME, 0), ("Z:", attr::DIR | attr::VOLUME, 0)] {
        let i = listing.push(n.as_bytes(), Meta { attrs, size, ..Default::default() });
        keys.push(listing.name(i));
    }
    let view = t.view_spec;
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    t.slot.publish(Arc::new(DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view, done: true, error: None, elapsed: Duration::from_millis(1) }));
    app.poll();
    let arena = bumpalo::Bump::new();
    let v = app.tab().view.as_ref().unwrap();
    let size = |name: &str| {
        let i = (0..3).find(|&i| v.listing().name(i) == name.as_bytes()).unwrap();
        app.cell_text(&arena, v.listing(), i, crate::ui::Column::Size).to_owned()
    };
    assert_eq!(size("Ubuntu-22.04"), "", "a WSL distro has no known size");
    assert_eq!(size("Z:"), "");
    assert!(!size("C:").is_empty());
    for (name, want) in [("C:", Some((1000, 400))), ("Z:", None), ("Ubuntu-22.04", None)] {
        app.tab_mut().view.as_mut().unwrap().clear_selection();
        select(&mut app, name);
        assert_eq!(app.subject().unwrap().drive, want, "{name}");
    }
}

#[test]
fn the_inspector_title_chevron_turns_with_the_card() {
    let mut a = app((1200, 700));
    press(&mut a, Key::Space, NO);
    select(&mut a, "c.docx");
    frame(&mut a);
    let turn = super::super::address::TURN;
    assert_eq!(a.preview.turn.value(Instant::now(), turn), 0.0);
    press(&mut a, Key::Char('I'), Mods { ctrl: true, ..Mods::default() });
    let t = Instant::now();
    a.frame(&mut Gfx::new(Mono, 2048), t);
    let mid = a.preview.turn.value(t + Duration::from_millis(50), turn);
    assert!(mid > 0.0 && mid < 90.0, "{mid}");
    a.frame(&mut Gfx::new(Mono, 2048), t + Duration::from_millis(400));
    assert_eq!(a.preview.turn.value(t + Duration::from_millis(400), turn), 90.0);
    a.animations = false;
    a.preview_click(PaneHit::CardClose);
    a.frame(&mut Gfx::new(Mono, 2048), t + Duration::from_millis(410));
    assert_eq!(a.preview.turn.value(t + Duration::from_millis(410), turn), 0.0, "without Animations it turns at once");
}

#[test]
fn the_inspector_opens_at_half_of_the_area_it_shares_until_the_divider_is_dragged() {
    let mut a = app((1200, 700));
    press(&mut a, Key::Space, NO);
    let half = |a: &App| {
        let (p, l) = (a.preview.r.pane, &a.layout);
        (p.w - (p.right() - l.header.x) / 2.0).abs() <= 1.0
    };
    assert!(half(&a), "{:?} {:?}", a.preview.r.pane, a.layout.header);
    a.on_event(&Event::Resized { width: 1500, height: 700 }, Instant::now());
    frame(&mut a);
    assert!(half(&a), "half of the new width after a resize");
    let split = a.preview.r.split;
    let (x, y) = (split.x + split.w / 2.0, split.y + 40.0);
    a.on_event(&Event::MouseMove { x, y }, Instant::now());
    a.on_event(&Event::MouseDown { x, y, button: crate::input::MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseMove { x: x - 100.0, y }, Instant::now());
    a.on_event(&Event::MouseUp { x: x - 100.0, y, button: crate::input::MouseButton::Left }, Instant::now());
    let dragged = a.pane_state().right_w;
    assert!(dragged != HALF && (dragged - a.preview.r.pane.w).abs() <= 1.0, "{dragged}");
    a.on_event(&Event::Resized { width: 1700, height: 700 }, Instant::now());
    frame(&mut a);
    assert_eq!(a.preview.r.pane.w, dragged, "a dragged size stays");
    let old = PaneState { right_w: 340.0, bottom_h: 260.0, ..Default::default() }.sanitized();
    assert_eq!((old.right_w, old.bottom_h), (HALF, HALF), "the old untouched defaults become half");
    let kept = PaneState { right_w: 410.0, bottom_h: 300.0, ..Default::default() }.sanitized();
    assert_eq!((kept.right_w, kept.bottom_h), (410.0, 300.0));
}

#[test]
fn an_inspector_below_resizes_from_its_own_edge_and_not_from_the_status_bar() {
    let mut a = app((1200, 700));
    press(&mut a, Key::Space, NO);
    a.preview.look.at = InspectorAt::Below;
    a.layout();
    frame(&mut a);
    let (pane, status, split) = (a.preview.r.pane, a.layout.status, a.preview.r.split);
    assert!(split.y < pane.y && split.bottom() > pane.y, "the grip straddles the inspector's top edge: {split:?} {pane:?}");
    assert!(split.y >= status.y + status.h / 2.0, "the grip is not on the status bar's top edge: {split:?} {status:?}");
    let x = pane.x + pane.w / 2.0;
    assert_ne!(a.hit(x, status.y + 1.0), Hit::Preview(PaneHit::Split), "the top of the status bar does not resize the inspector");
    let y = pane.y;
    assert_eq!(a.hit(x, y), Hit::Preview(PaneHit::Split));
    let before = pane.h;
    a.on_event(&Event::MouseMove { x, y }, Instant::now());
    a.on_event(&Event::MouseDown { x, y, button: crate::input::MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseMove { x, y: y - 60.0 }, Instant::now());
    a.on_event(&Event::MouseUp { x, y: y - 60.0, button: crate::input::MouseButton::Left }, Instant::now());
    assert!((a.preview.r.pane.h - before - 60.0).abs() <= 1.0, "{} -> {}", before, a.preview.r.pane.h);
}

#[test]
fn the_inspector_dock_bar_shows_only_while_the_inspector_has_focus_and_in_pieces_like_a_panels() {
    let mut a = app((1200, 700));
    a.animations = false;
    press(&mut a, Key::Space, NO);
    select(&mut a, "a.rs");
    frame(&mut a);
    let gen = requests(&mut a).last().expect("a preview request").gen;
    a.on_preview(gen, crate::preview::PreviewData::Doc(crate::preview::text_doc("alpha\nbeta", None)));
    frame(&mut a);
    assert_eq!(a.preview.r.foot.h, 0.0, "the list has focus, so the inspector keeps no dock bar");
    assert_eq!(a.preview.r.body.bottom(), a.preview.r.pane.bottom() - 6.0, "its text runs to the bottom instead");
    let body = a.preview.r.body;
    a.on_event(&Event::MouseDown { x: body.x + 5.0, y: body.y + 5.0, button: crate::input::MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseUp { x: body.x + 5.0, y: body.y + 5.0, button: crate::input::MouseButton::Left }, Instant::now());
    let mut g = Gfx::new(Mono, 2048);
    a.frame(&mut g, Instant::now());
    let foot = a.preview.r.foot;
    assert!(foot.h > 0.0 && a.focus == Focus::Preview, "a click in the inspector focuses it and brings its bar in");
    let solid = g.dl.instances.iter().any(|i| i.rect[0] == foot.x && i.rect[2] == foot.w && i.rect[1] == foot.y);
    assert!(!solid, "the bar is drawn in pieces, not as one strip across the inspector");
    press(&mut a, Key::Tab, NO);
    frame(&mut a);
    assert_ne!(a.focus, Focus::Preview);
    assert_eq!(a.preview.r.foot.h, 0.0, "the bar leaves with the focus");
}

#[test]
fn a_text_filter_uses_the_inspector_footer_with_the_status_bar_disabled() {
    let mut a = text_preview((1200, 700), "alpha\nbeta");
    a.prefs.status_bar = false;
    a.animations = false;
    let body = a.preview.r.body;
    mouse(&mut a, (body.x + 5.0, body.y + 5.0), MouseButton::Left, 1);
    frame(&mut a);
    assert_eq!(a.focus, Focus::Preview);
    assert_eq!(a.preview.r.foot.h, 0.0);
    assert!(a.run_action("inspector.filter", Instant::now()));
    a.on_event(&Event::Char('b'), Instant::now());
    frame(&mut a);
    let r = a.preview.r;
    assert!(r.filter.w > 0.0 && r.foot.contains(r.filter.x, r.filter.y));
    assert_eq!(a.preview.doc.as_ref().unwrap().shown, 1);
    press(&mut a, Key::Escape, NO);
    frame(&mut a);
    assert_eq!(a.preview.r.foot.h, 0.0);
}

#[test]
fn ctrl_f_filters_the_inspector_it_has_focus_and_the_cross_clears_it() {
    let mut a = text_preview((1200, 700), "alpha\nbeta");
    a.animations = false;
    let body = a.preview.r.body;
    mouse(&mut a, (body.x + 5.0, body.y + 5.0), MouseButton::Left, 1);
    frame(&mut a);
    press(&mut a, Key::Char('F'), CTRL);
    assert!(a.inspector_field_focused());
    assert!(a.tab().filter.is_none());
    a.on_event(&Event::Char('b'), Instant::now());
    frame(&mut a);
    assert_eq!(a.preview.doc.as_ref().unwrap().shown, 1);
    let cross = a.preview.buttons.iter().find(|(_, h)| *h == PaneHit::FilterClear).map(|(r, _)| *r).expect("clear button");
    assert!(a.preview.r.filter.contains(cross.x + cross.w / 2.0, cross.y + cross.h / 2.0));
    mouse(&mut a, (cross.x + cross.w / 2.0, cross.y + cross.h / 2.0), MouseButton::Left, 1);
    frame(&mut a);
    assert!(a.preview.filter.is_none());
    assert_eq!(a.preview.doc.as_ref().unwrap().shown, 2);
    a.focus = Focus::List;
    press(&mut a, Key::Char('F'), CTRL);
    assert_eq!(a.focus, Focus::Filter);
    assert!(a.preview.filter.is_none());
}

#[test]
fn online_only_files_show_basic_info_until_the_download_button_is_clicked() {
    use crate::listing::{ChangeKind, DirChange};
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    let change = |attrs| DirChange { label: crate::listing::Label::Keep, kind: ChangeKind::Modified, name: b"a.rs".to_vec(), meta: Some(Meta { attrs, size: 100, modified: 1, ..Default::default() }) };
    a.tab_mut().view.as_mut().unwrap().apply(&change(attr::ONLINE_ONLY));
    select(&mut a, "a.rs");
    frame(&mut a);
    frame(&mut a);
    assert!(requests(&mut a).is_empty(), "selecting an online-only file reads nothing");
    assert!(matches!(a.preview.content, Content::Basic(Some(Note::OnlineOnly))));
    let r = a.preview_rect(PaneHit::Download).expect("a download button");
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    assert!(matches!(a.preview_hit(x, y), Some(Hit::Preview(PaneHit::Download))));
    a.on_event(&Event::MouseMove { x, y }, Instant::now());
    a.on_event(&Event::MouseDown { x, y, button: crate::input::MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseUp { x, y, button: crate::input::MouseButton::Left }, Instant::now());
    frame(&mut a);
    let asked = requests(&mut a).pop().expect("the click previews the file");
    assert_eq!((asked.path, asked.details), (FsPath::parse(r"C:\work\a.rs").unwrap(), false));
    assert!(matches!(a.preview.content, Content::Loading));
    select(&mut a, "b.png");
    frame(&mut a);
    assert_eq!(requests(&mut a).len(), 1);
    a.tab_mut().view.as_mut().unwrap().apply(&change(attr::PINNED));
    select(&mut a, "a.rs");
    frame(&mut a);
    assert_eq!(requests(&mut a).len(), 1, "a file kept on the device previews at once");
}

#[test]
fn only_files_away_from_the_device_wait_for_a_download() {
    assert!(preview::waits_for_download(attr::ONLINE_ONLY));
    assert!(preview::waits_for_download(attr::OFFLINE | attr::READONLY));
    assert!(!preview::waits_for_download(0));
    assert!(!preview::waits_for_download(attr::PINNED));
    assert!(!preview::waits_for_download(attr::DIR | attr::ONLINE_ONLY), "a folder preview lists names only");
    assert!(!preview::waits_for_download(attr::VOLUME | attr::OFFLINE));
}

#[test]
fn the_wheel_scrolls_unwrapped_text_and_large_images_sideways() {
    let mut a = app((1200, 700));
    press(&mut a, Key::Space, NO);
    select(&mut a, "a.rs");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Doc(preview::text_doc(&"word ".repeat(400), None)));
    a.preview.look.wrap = Some(false);
    frame(&mut a);
    assert!(a.preview.hmax > 0.0);
    let b = a.preview.r.body;
    a.on_event(&Event::MouseMove { x: b.x + 20.0, y: b.y + 10.0 }, Instant::now());
    assert_eq!(a.hover, Hit::Preview(PaneHit::Body));
    a.on_event(&Event::Wheel { dx: 1.0, dy: 0.0 }, Instant::now());
    let right = a.preview.hscroll;
    assert!(right > 0.0 && a.preview.scroll == 0.0);
    let shift = Mods { shift: true, ..NO };
    a.on_event(&Event::Key { key: Key::Other, mods: shift, pressed: false }, Instant::now());
    a.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    assert!(a.preview.hscroll > right, "Shift+wheel scrolls sideways");
    let size = a.settings.opts.inspector_size;
    let ctrl = Mods { ctrl: true, ..NO };
    a.on_event(&Event::Key { key: Key::Other, mods: ctrl, pressed: false }, Instant::now());
    a.on_event(&Event::Wheel { dx: -1.0, dy: 0.0 }, Instant::now());
    assert_eq!(a.settings.opts.inspector_size, size, "a sideways Ctrl+wheel does not resize the text");
    a.on_event(&Event::Key { key: Key::Other, mods: NO, pressed: false }, Instant::now());
    a.preview.look.wrap = Some(true);
    frame(&mut a);
    assert_eq!((a.preview.hmax, a.preview.hscroll), (0.0, 0.0));
    select(&mut a, "b.png");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Image(Bitmap { width: 4000, height: 20, rgba: vec![255; 320_000] }));
    a.preview.look.scale = Scale::Original;
    frame(&mut a);
    assert!(a.preview.hmax > 0.0);
    a.on_event(&Event::Wheel { dx: 2.0, dy: 0.0 }, Instant::now());
    assert!(a.preview.hscroll > 0.0);
}

const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };

fn text_preview(size: (u32, u32), text: &str) -> App {
    let mut a = app(size);
    press(&mut a, Key::Space, NO);
    select(&mut a, "a.rs");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Doc(preview::text_doc(text, None)));
    frame(&mut a);
    a.drain_effects().for_each(drop);
    a
}

fn spot_xy(a: &App, line: usize, col: usize) -> (f32, f32) {
    let b = a.preview.r.body;
    let l = &a.preview.doc.as_ref().unwrap().lines[line];
    (b.x + a.preview.r.gutter + col as f32 * 10.0 + 2.0 - a.preview.hscroll, b.y + l.y + l.h / 2.0 - a.preview.scroll)
}

fn mouse(a: &mut App, (x, y): (f32, f32), button: MouseButton, clicks: u8) {
    a.on_event(&Event::MouseDown { x, y, button, clicks }, Instant::now());
    a.on_event(&Event::MouseUp { x, y, button }, Instant::now());
}

fn drag(a: &mut App, from: (f32, f32), to: (f32, f32)) {
    a.on_event(&Event::MouseDown { x: from.0, y: from.1, button: MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseMove { x: to.0, y: to.1 }, Instant::now());
    a.on_event(&Event::MouseUp { x: to.0, y: to.1, button: MouseButton::Left }, Instant::now());
}

fn drag_spots(a: &mut App, from: (usize, usize), to: (usize, usize)) {
    let (f, t) = (spot_xy(a, from.0, from.1), spot_xy(a, to.0, to.1));
    drag(a, f, t);
}

fn click_spot(a: &mut App, at: (usize, usize), button: MouseButton, clicks: u8) {
    let xy = spot_xy(a, at.0, at.1);
    mouse(a, xy, button, clicks);
}

fn copied(a: &mut App, key: Key, mods: Mods) -> (Vec<String>, bool) {
    a.drain_effects().for_each(drop);
    press(a, key, mods);
    let fx: Vec<Effect> = a.drain_effects().collect();
    let text = fx.iter().filter_map(|e| if let Effect::SetClipboard(s) = e { Some(s.clone()) } else { None }).collect();
    (text, fx.iter().any(|e| matches!(e, Effect::SetClipboardFiles { .. })))
}

fn shown_menu(a: &mut App) -> Vec<(String, bool)> {
    let m = a.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m.menu) } else { None }).expect("a menu");
    m.into_iter().filter_map(|i| if let crate::ui::MenuItem::Command { label, disabled, .. } = i { Some((label, disabled)) } else { None }).collect()
}

#[test]
fn dragging_across_the_text_preview_selects_text_that_ctrl_c_copies_instead_of_the_files() {
    let mut a = text_preview((1200, 700), "alpha beta\ngamma delta");
    let lb = if a.caps.unix_paths { "\n" } else { "\r\n" };
    drag_spots(&mut a, (0, 6), (1, 5));
    assert_eq!(a.focus, Focus::Preview);
    frame(&mut a);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL), (vec![format!("beta{lb}gamma")], false));
    assert_eq!(copied(&mut a, Key::Insert, CTRL), (vec![format!("beta{lb}gamma")], false));
    drag_spots(&mut a, (1, 5), (0, 6));
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [format!("beta{lb}gamma")], "dragging backwards selects the same text");
}

#[test]
fn ctrl_c_in_the_file_list_still_copies_files_while_the_preview_holds_a_selection() {
    let mut a = text_preview((1200, 700), "alpha beta\ngamma delta");
    drag_spots(&mut a, (0, 0), (0, 5));
    a.focus = Focus::List;
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL), (Vec::new(), true));
    press(&mut a, Key::Char('A'), CTRL);
    assert!(a.tab().view.as_ref().unwrap().selected_count() > 1, "Ctrl+A in the list selects every file");
    let mut fresh = text_preview((1200, 700), "alpha");
    assert_eq!(copied(&mut fresh, Key::Char('C'), CTRL), (Vec::new(), true), "nothing clicked in the preview, so the list keeps Ctrl+C");
}

#[test]
fn double_click_takes_a_word_triple_click_the_line_shift_click_extends_and_ctrl_a_takes_all() {
    let mut a = text_preview((1200, 700), "let snake_case = 42;\nnext line\n\nlast");
    let lb = if a.caps.unix_paths { "\n" } else { "\r\n" };
    let at = spot_xy(&a, 0, 7);
    mouse(&mut a, at, MouseButton::Left, 1);
    mouse(&mut a, at, MouseButton::Left, 2);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["snake_case"]);
    mouse(&mut a, at, MouseButton::Left, 1);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["let snake_case = 42;"]);
    click_spot(&mut a, (1, 0), MouseButton::Left, 1);
    a.mods.shift = true;
    click_spot(&mut a, (3, 2), MouseButton::Left, 1);
    a.mods.shift = false;
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [format!("next line{lb}{lb}la")]);
    let (text, files) = copied(&mut a, Key::Char('A'), CTRL);
    assert!(text.is_empty() && !files);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [format!("let snake_case = 42;{lb}next line{lb}{lb}last")]);
    assert_eq!(a.tab().view.as_ref().unwrap().selected_count(), 1, "Ctrl+A in the preview leaves the file selection alone");
}

#[test]
fn the_preview_context_menu_copies_and_selects_all_text() {
    let mut a = text_preview((1200, 700), "one two");
    click_spot(&mut a, (0, 1), MouseButton::Right, 1);
    assert_eq!(a.focus, Focus::Preview);
    assert_eq!(shown_menu(&mut a), [(S::MenuCopy.t().to_owned(), true), (S::MenuFieldSelectAll.t().to_owned(), false)]);
    a.on_event(&Event::MenuCommand(1), Instant::now());
    a.on_event(&Event::MenuCommand(0), Instant::now());
    let fx: Vec<Effect> = a.drain_effects().collect();
    assert!(fx.iter().any(|e| matches!(e, Effect::SetClipboard(s) if s == "one two")));
    assert!(!fx.iter().any(|e| matches!(e, Effect::SetClipboardFiles { .. })));
    click_spot(&mut a, (0, 1), MouseButton::Right, 1);
    assert_eq!(shown_menu(&mut a)[0], (S::MenuCopy.t().to_owned(), false), "a right click keeps the selection");
}

#[test]
fn selection_follows_the_sideways_scroll_of_unwrapped_text() {
    let line = (0..300).map(|k| char::from(b'a' + (k % 26) as u8)).collect::<String>();
    let mut a = text_preview((1200, 700), &line);
    a.preview.look.wrap = Some(false);
    frame(&mut a);
    assert!(a.preview.hmax > 500.0);
    a.preview.hscroll = 500.0;
    frame(&mut a);
    let b = a.preview.r.body;
    let x0 = b.x + a.preview.r.gutter;
    let y = spot_xy(&a, 0, 0).1;
    drag(&mut a, (x0 + 2.0, y), (x0 + 32.0, y));
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [line[50..53].to_owned()]);
    drag(&mut a, (x0 + 2.0, y), (b.right() + 400.0, y));
    assert!(a.preview.hscroll > 500.0, "dragging past the edge scrolls sideways");
    a.preview.look.wrap = Some(true);
    frame(&mut a);
    assert_eq!(a.preview.hmax, 0.0);
}

#[test]
fn a_long_text_copies_only_on_request_and_empty_or_binary_previews_copy_nothing() {
    let long = "x".repeat(preview::TEXT_CHARS + 50);
    let mut a = text_preview((1200, 700), &long);
    a.preview.look.wrap = Some(false);
    frame(&mut a);
    click_spot(&mut a, (0, 0), MouseButton::Left, 1);
    press(&mut a, Key::Char('A'), CTRL);
    for _ in 0..3 {
        frame(&mut a);
    }
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::SetClipboard(_))), "frames never touch the clipboard");
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0.iter().map(String::len).collect::<Vec<_>>(), [preview::TEXT_CHARS]);
    let mut empty = text_preview((1200, 700), "");
    click_spot(&mut empty, (0, 3), MouseButton::Left, 2);
    press(&mut empty, Key::Char('A'), CTRL);
    assert_eq!(copied(&mut empty, Key::Char('C'), CTRL), (Vec::new(), false));
    select(&mut empty, "c.docx");
    frame(&mut empty);
    let r = requests(&mut empty).pop().unwrap();
    empty.on_preview(r.gen, PreviewData::Basic { poster: None, note: None });
    frame(&mut empty);
    assert_eq!(empty.focus, Focus::Preview);
    assert_eq!(copied(&mut empty, Key::Char('C'), CTRL), (Vec::new(), false), "Ctrl+C in a focused preview never copies the files");
}

#[test]
fn a_narrow_pane_still_selects_and_a_new_subject_drops_the_selection() {
    let mut a = text_preview((420, 260), "alpha beta gamma delta epsilon");
    drag_spots(&mut a, (0, 0), (0, 2));
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["al"]);
    select(&mut a, "c.docx");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Doc(preview::text_doc("other", None)));
    frame(&mut a);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL), (Vec::new(), false));
}

#[test]
fn images_copy_as_images_from_ctrl_c_and_the_context_menu() {
    let mut a = app((1200, 700));
    press(&mut a, Key::Space, NO);
    select(&mut a, "b.png");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    let image = Bitmap { width: 2, height: 1, rgba: vec![255, 0, 0, 255, 0, 0, 0, 0] };
    a.on_preview(r.gen, PreviewData::Image(image.clone()));
    frame(&mut a);
    a.drain_effects().for_each(drop);
    let images = |a: &mut App| a.drain_effects().filter_map(|e| if let Effect::SetClipboardImage(b) = e { Some((b.width, b.height, b.rgba)) } else { None }).collect::<Vec<_>>();
    press(&mut a, Key::Char('C'), CTRL);
    assert!(images(&mut a).is_empty(), "the list keeps Ctrl+C until the image is clicked");
    let b = a.preview.r.body;
    mouse(&mut a, (b.x + b.w / 2.0, b.y + b.h / 2.0), MouseButton::Right, 1);
    assert_eq!(shown_menu(&mut a), [(S::PreviewCopyImage.t().to_owned(), false)]);
    a.on_event(&Event::MenuCommand(0), Instant::now());
    assert_eq!(images(&mut a), [(2, 1, image.rgba.clone())]);
    let (text, files) = copied(&mut a, Key::Char('C'), CTRL);
    assert!(text.is_empty() && !files);
    press(&mut a, Key::Char('C'), CTRL);
    assert_eq!(images(&mut a).len(), 1);
}

#[test]
fn a_shrunk_preview_image_is_copied_at_full_size() {
    let mut a = app((1200, 700));
    press(&mut a, Key::Space, NO);
    select(&mut a, "b.png");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    let side = a.preview.image_px;
    let shrunk = Bitmap { width: side, height: 1, rgba: vec![9; side as usize * 4] };
    a.on_preview(r.gen, PreviewData::Image(shrunk.clone()));
    frame(&mut a);
    a.drain_effects().for_each(drop);
    let b = a.preview.r.body;
    mouse(&mut a, (b.x + b.w / 2.0, b.y + b.h / 2.0), MouseButton::Left, 1);
    a.drain_effects().for_each(drop);
    press(&mut a, Key::Char('C'), CTRL);
    let effects: Vec<Effect> = a.drain_effects().collect();
    assert!(!effects.iter().any(|e| matches!(e, Effect::SetClipboardImage(_))), "the shrunk copy is not what lands on the clipboard");
    let full = effects.iter().find_map(|e| if let Effect::Preview(q) = e { Some(q.clone()) } else { None }).expect("the file is decoded again at full size");
    assert_eq!((full.px, full.path.clone(), full.details), (crate::preview::COPY_PX, r.path.clone(), false));
    assert!(full.cancel.is_current(full.gen));
    let big = Bitmap { width: side * 3, height: 2, rgba: vec![7; side as usize * 24] };
    a.on_preview(full.gen, PreviewData::Image(big.clone()));
    let copied: Vec<(u32, u32)> = a.drain_effects().filter_map(|e| if let Effect::SetClipboardImage(b) = e { Some((b.width, b.height)) } else { None }).collect();
    assert_eq!(copied, [(side * 3, 2)]);
    assert_eq!(a.preview.image.as_ref().map(|b| b.width), Some(side), "the pane keeps showing its own copy");
    press(&mut a, Key::Char('C'), CTRL);
    let again = requests(&mut a).pop().unwrap();
    a.on_preview(again.gen, PreviewData::Basic { poster: None, note: None });
    let copied: Vec<(u32, u32)> = a.drain_effects().filter_map(|e| if let Effect::SetClipboardImage(b) = e { Some((b.width, b.height)) } else { None }).collect();
    assert_eq!(copied, [(side, 1)], "when the file cannot be decoded again the shown image is copied");
    assert!(matches!(a.preview.content, Content::Image));
}

#[test]
fn copied_text_follows_paragraphs_words_and_the_line_filter() {
    let d = preview::text_doc("one two\n\nthree", None);
    assert_eq!(para_span(&d, 1), (7, 7));
    assert_eq!(para_span(&d, 2), (7, 12));
    assert_eq!(para_span(&d, 9), (12, 12));
    let all = (Spot::default(), Spot { para: 2, at: 12 });
    assert_eq!(picked_text(&d, all, "", "\n"), "one two\n\nthree");
    assert_eq!(picked_text(&d, all, "t", "\n"), "one two\nthree", "hidden lines stay out of the copy");
    assert_eq!(picked_text(&d, (Spot { para: 0, at: 3 }, Spot { para: 0, at: 3 }), "", "\n"), "");
    assert_eq!(picked_text(&preview::text_doc("", None), all, "", "\n"), "");
    assert_eq!(word_at("let snake_case = 42;", 7), 4..14);
    assert_eq!(word_at("a  b", 2), 1..3);
    assert_eq!(word_at("x.y", 1), 0..1);
    assert_eq!(word_at("", 0), 0..0);
    assert_eq!(word_at("été", 1), 0..5);
}

#[test]
fn the_selection_is_painted_under_the_picked_characters_and_dims_without_focus() {
    let mut a = text_preview((1200, 700), "alpha beta\ngamma");
    drag_spots(&mut a, (0, 6), (1, 0));
    let painted = |a: &mut App, color: u32| {
        let mut g = Gfx::new(Mono, 2048);
        a.frame(&mut g, Instant::now());
        g.dl.instances.iter().filter(|i| i.color == color).map(|i| (i.rect[0], i.rect[2])).collect::<Vec<_>>()
    };
    let x0 = a.preview.r.body.x + a.preview.r.gutter;
    let lit = a.theme().text_selection.0;
    let line_h = a.preview.doc.as_ref().unwrap().lines[0].h;
    assert_eq!(painted(&mut a, lit), [(x0 + 60.0, 40.0 + (line_h * 0.3).round())], "the line break shows as a short tail");
    a.focus = Focus::List;
    let dim = a.theme().selection_inactive.0;
    assert!(painted(&mut a, dim).contains(&(x0 + 60.0, 40.0 + (line_h * 0.3).round())));
}

#[test]
fn shift_arrows_extend_the_preview_selection_like_a_text_editor() {
    const SHIFT: Mods = Mods { ctrl: false, shift: true, alt: false };
    let mut a = text_preview((1200, 700), "one two\nthree\nfour");
    click_spot(&mut a, (0, 4), MouseButton::Left, 1);
    for _ in 0..3 {
        press(&mut a, Key::Right, SHIFT);
    }
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["two"]);
    press(&mut a, Key::Down, SHIFT);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["two\r\nthree"], "Shift+Down runs to the same column on the next line, here its end");
    press(&mut a, Key::Left, SHIFT);
    press(&mut a, Key::Home, SHIFT);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["two\r\n"]);
    press(&mut a, Key::End, Mods { ctrl: true, shift: true, alt: false });
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["two\r\nthree\r\nfour"]);
    press(&mut a, Key::Right, SHIFT);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["two\r\nthree\r\nfour"], "the end of the text stops the caret");
    press(&mut a, Key::Home, Mods { ctrl: true, shift: true, alt: false });
    press(&mut a, Key::Up, SHIFT);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["one "], "the selection flips to the anchor's left");
    let before = a.preview.pick.range();
    press(&mut a, Key::Right, NO);
    assert_eq!(a.preview.pick.range(), before, "an arrow without Shift does not touch the selection");
}

#[test]
fn a_hosted_preview_released_for_an_operation_hides_and_comes_back_when_it_ends() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "c.docx");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Handler("{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}".into()));
    frame(&mut a);
    a.drain_effects().for_each(drop);
    a.on_event(&Event::Hosted(HostEvent::Released { gen: r.gen + 1 }), Instant::now());
    assert!(matches!(a.preview.content, Content::Handler) && !a.drain_effects().any(|e| matches!(e, Effect::Host(_))), "another preview's release changes nothing");
    a.on_event(&Event::Hosted(HostEvent::Released { gen: r.gen }), Instant::now());
    assert!(matches!(a.preview.content, Content::Basic(None)));
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Host(HostCmd::Close))), "the preview window leaves the pane");
    frame(&mut a);
    assert!(requests(&mut a).is_empty(), "nothing reopens the file while the operation runs");
    let tab = a.tab().id;
    a.op_done(tab, 77, Some("The process cannot access the file".into()), None, Instant::now());
    frame(&mut a);
    assert_eq!(requests(&mut a).len(), 1, "the file is still there, so its preview comes back");
}

#[test]
fn a_file_from_the_internet_offers_unblocking_and_previews_again_once_unblocked() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "c.docx");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Handler("{84F66100-FF7C-4fb4-B0C0-02CD7FB668FE}".into()));
    frame(&mut a);
    a.drain_effects().for_each(drop);
    a.on_event(&Event::Hosted(HostEvent::FromWeb { gen: r.gen + 1 }), Instant::now());
    assert!(matches!(a.preview.content, Content::Handler), "another preview's refusal changes nothing");
    a.on_event(&Event::Hosted(HostEvent::FromWeb { gen: r.gen }), Instant::now());
    assert!(matches!(a.preview.content, Content::Basic(Some(Note::FromWeb))));
    frame(&mut a);
    let b = a.preview_rect(PaneHit::Unblock).expect("an unblock button");
    let (x, y) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
    a.on_event(&Event::MouseMove { x, y }, Instant::now());
    a.on_event(&Event::MouseDown { x, y, button: crate::input::MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseUp { x, y, button: crate::input::MouseButton::Left }, Instant::now());
    let path = FsPath::parse(r"C:\work\c.docx").unwrap();
    let (id, op) = a.drain_effects().find_map(|e| if let Effect::Provider { req: crate::provider::ProviderRequest::Op { id, op, .. }, .. } = e { Some((id, op)) } else { None }).expect("the click starts an operation");
    assert_eq!(op, crate::provider::FileOp::SetAttributes { items: vec![path.clone()], set: 0, clear: 0, unblock: true });
    frame(&mut a);
    assert!(requests(&mut a).is_empty(), "the preview waits for the file to be unblocked");
    let tab = a.tab().id;
    a.op_done(tab, id, None, Some(crate::provider::OpReport::new(op, vec![(path.clone(), path.clone())])), Instant::now());
    frame(&mut a);
    let again = requests(&mut a).pop().expect("the unblocked file previews again");
    assert_eq!(again.path, path);
}

fn nested_icon_app() -> App {
    let mut a = App::new(Persisted { path: Location::parse("/tmp/root").unwrap(), ..Default::default() }, Vec::new(), 0, false, 1.0, (1200, 700), Instant::now());
    let view = crate::sort::ViewSpec { deep: true, ..Default::default() };
    a.tab_mut().view_spec = view;
    let t = a.tab();
    let mut listing = Listing::default();
    let meta = Meta { size: 42, modified: 7, ..Default::default() };
    listing.push(b"image", meta);
    listing.push_nested(b"image", meta, 0, b"sub");
    listing.push_nested(b"image", meta, 0, b"other");
    let mut keys = SortKeys::new(CaseMode::Sensitive);
    for i in 0..listing.len() as u32 {
        keys.push(listing.name(i));
    }
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order: vec![0, 1, 2], view, done: true, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    a.poll();
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    a.drain_effects().for_each(drop);
    a
}

fn nested_icon_select(a: &mut App, index: u32) {
    let v = a.tab_mut().view.as_mut().unwrap();
    v.clear_selection();
    v.set_selected(index, true);
    v.focus = Some(index);
}

fn nested_icon_header(a: &mut App, gfx: &mut Gfx<Mono>) -> Vec<IconRequest> {
    a.frame(gfx, Instant::now());
    let gen = a
        .drain_effects()
        .find_map(|e| match e {
            Effect::Preview(r) if !r.details => Some(r.gen),
            _ => None,
        })
        .unwrap();
    a.on_preview(gen, PreviewData::Basic { poster: None, note: None });
    a.frame(gfx, Instant::now());
    let px = a.s(ICON_PX) as u32;
    a.drain_effects()
        .filter_map(|e| match e {
            Effect::Icon(r) if r.kind == super::super::IconKind::Content && r.size == px => Some(r),
            _ => None,
        })
        .collect()
}

#[test]
fn nested_extensionless_preview_uses_the_selected_path_instead_of_the_root_namesake() {
    let mut a = nested_icon_app();
    let mut gfx = Gfx::new(Mono, 2048);
    for (index, path, parent) in [(0, "/tmp/root/image", "/tmp/root"), (1, "/tmp/root/sub/image", "/tmp/root/sub")] {
        nested_icon_select(&mut a, index);
        let subject = a.subject().unwrap();
        assert_eq!(subject.path.as_ref().unwrap().as_bytes(), path.as_bytes());
        assert_eq!(subject.dir_key, parent.as_bytes());
        let reqs = nested_icon_header(&mut a, &mut gfx);
        if cfg!(target_os = "linux") {
            assert_eq!(reqs.len(), 1);
            assert_eq!(reqs[0].path.as_bytes(), path.as_bytes(), "the worker must sniff the selected PNG path, not the root PDF path");
            let expected = super::super::icon_key(b"image", b"", &subject.entry.unwrap(), a.s(ICON_PX) as u32, parent.as_bytes(), a.icon_epoch);
            assert_eq!(reqs[0].key, expected.0, "list and preview use the same actual parent in their keys");
        }
    }
}

#[test]
fn nested_extensionless_preview_never_reuses_another_subfolders_loaded_icon() {
    let mut a = nested_icon_app();
    let mut gfx = Gfx::new(Mono, 2048);
    nested_icon_select(&mut a, 1);
    let first = nested_icon_header(&mut a, &mut gfx);
    let first_parent = a.subject().unwrap().dir_key;
    for req in &first {
        a.on_icon(&mut gfx, req.key, super::super::IconResult::Ready(Bitmap { width: 1, height: 1, rgba: vec![0, 0, 255, 255] }));
    }
    nested_icon_select(&mut a, 2);
    let second = nested_icon_header(&mut a, &mut gfx);
    assert_ne!(first_parent, a.subject().unwrap().dir_key);
    if cfg!(target_os = "linux") {
        assert_eq!((first.len(), second.len()), (1, 1));
        assert_ne!(first[0].key, second[0].key, "equal basename, size and mtime do not alias different parents");
        assert_eq!(first[0].path.as_bytes(), b"/tmp/root/sub/image");
        assert_eq!(second[0].path.as_bytes(), b"/tmp/root/other/image");
    }
}

#[test]
fn a_finger_scrolls_preview_text_and_large_images_both_ways_without_selecting() {
    let text = format!("{}\n", "word ".repeat(12)).repeat(300);
    let mut a = text_preview((1200, 700), &text);
    a.preview.look.wrap = Some(false);
    frame(&mut a);
    assert!(a.preview.hmax > 100.0 && a.preview.extent > a.preview.r.body.h + 400.0, "{} {} {}", a.preview.hmax, a.preview.extent, a.preview.r.body.h);
    let picked = a.preview.pick.range();
    let b = a.preview.r.body;
    let (x, y) = (b.x + b.w / 2.0, b.bottom() - 40.0);
    let t = Instant::now() + Duration::from_secs(1);
    let end = a.touch_swipe((x, y), (x - 80.0, y - 120.0), t);
    assert!((a.preview.scroll - 120.0).abs() <= 1.0 && (a.preview.hscroll - 80.0).abs() <= 1.0, "the text follows the finger: {} {}", a.preview.scroll, a.preview.hscroll);
    assert_eq!(a.preview.pick.range(), picked, "panning selects no text");
    assert_eq!(a.drag, Drag::None);
    a.touch_flick(end, |a| a.preview.scroll);

    select(&mut a, "b.png");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Image(Bitmap { width: 2000, height: 2000, rgba: vec![255; 16_000_000] }));
    a.preview.look.scale = Scale::Original;
    frame(&mut a);
    assert!(a.preview.hmax > 100.0);
    let (scroll, hscroll) = (a.preview.scroll, a.preview.hscroll);
    let t = Instant::now() + Duration::from_secs(30);
    a.touch_swipe((x, y), (x - 60.0, y - 90.0), t);
    assert!((a.preview.hscroll - hscroll - 60.0).abs() <= 1.0 && (a.preview.scroll - scroll - 90.0).abs() <= 1.0, "a large image pans under the finger: {} {}", a.preview.scroll, a.preview.hscroll);
}

#[test]
fn clicking_the_file_list_after_the_inspector_restores_arrow_navigation() {
    for video in [true, false] {
        let mut a = if video {
            let mut a = app((1200, 700));
            a.set_pane_state(PaneState { visible: true, ..Default::default() });
            add_file(&mut a, "movie.mp4");
            let gen = shown_media(&mut a, "movie.mp4", true);
            a.on_event(&Event::Hosted(HostEvent::Media { gen, position: 1.0, duration: 10.0, playing: true }), Instant::now());
            a
        } else {
            text_preview((1200, 700), "text")
        };
        let body = a.preview.r.body;
        mouse(&mut a, (body.x + 2.0, body.y + 2.0), MouseButton::Left, 1);
        assert_eq!(a.focus, Focus::Preview);
        let row = a.row_rect(0).unwrap();
        mouse(&mut a, (row.x + 100.0, row.y + row.h / 2.0), MouseButton::Left, 1);
        assert_eq!(a.focus, Focus::List);
        press(&mut a, Key::Down, NO);
        let view = a.tab().view.as_ref().unwrap();
        let second = view.snap().order[1];
        assert_eq!(view.focus, Some(second));
        assert_eq!(view.selected().collect::<Vec<_>>(), [second]);
    }
}

#[test]
fn a_dark_readme_at_normal_scale_wraps_text_and_keeps_table_cells_readable() {
    let mut a = app((960, 720));
    a.on_event(&Event::ThemeChanged { dark: true }, Instant::now());
    a.set_pane_state(PaneState { visible: true, right_w: 240.0, ..Default::default() });
    let text = "# README\n\nA long paragraph with enough words to fill several lines of a narrow inspector.\n\n- A list entry with some more words\n\n```\ncode with several words that need more than one line\n```\n\nName | Description\n--- | ---\nExample | Several words in a narrow cell\n\nhttps://example.org/a/long/path/whose/visible/address/must/wrap";
    a.preview.content = Content::Doc(preview::markdown_doc(text));
    let body = a.preview.r.body;
    assert!((200.0..=240.0).contains(&body.w));
    assert_eq!(a.scale, 1.0);
    assert!(a.dark);
    let mut g = Gfx::new(Mono, 1024);
    let t = &theme::DARK;
    a.draw_doc(&mut g, t);
    let layout = a.preview.doc.as_ref().unwrap();
    let Content::Doc(doc) = &a.preview.content else { unreachable!() };
    assert_eq!(layout.grids.len(), 1);
    assert!(layout.lines.len() > doc.paras.len());
    for line in &layout.lines {
        for piece in &layout.pieces[line.pieces.start as usize..line.pieces.end as usize] {
            let grid = Grid::at(&layout.grids, line.y);
            let area = grid.map_or(body, |g| g.cell_clip(body, piece.x));
            let x = body.x + piece.x;
            let run = &doc.runs[piece.run as usize];
            let span = &doc.text[piece.start as usize..piece.end as usize];
            let width = g.measure(span.trim_end_matches(' '), run_font(run, line.block, a.scale, crate::ui::options::mono_px(a.settings.opts.inspector_size)));
            assert!(x >= area.x && x + width <= area.right() + 0.01, "{span:?} outside {area:?}");
        }
    }
    use crate::render::kind;
    assert!(g.dl.instances.iter().any(|i| i.kind == kind::GLYPH));
    for (index, glyph) in g.dl.instances.iter().enumerate().filter(|(_, i)| i.kind == kind::GLYPH) {
        let [x, y, w, h] = glyph.rect;
        let mut bg = t.bg;
        for layer in g.dl.instances[..index].iter().filter(|i| i.kind == kind::SOLID) {
            let [lx, ly, lw, lh] = layer.rect;
            if Rect::new(lx, ly, lw, lh).contains(x + w * 0.5, y + h * 0.5) {
                let overlay = Color(layer.color);
                bg = theme::mix(bg, overlay, overlay.to_f32()[3]);
            }
        }
        assert!(theme::contrast(Color(glyph.color), bg) >= 4.5, "glyph at {x},{y}");
    }
}

fn facts_preview(poster: bool) -> App {
    let mut a = app((1200, 780));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "c.docx");
    frame(&mut a);
    let r = requests(&mut a).pop().unwrap();
    a.on_preview(r.gen, PreviewData::Basic { poster: None, note: None });
    a.on_preview(
        r.gen,
        PreviewData::Facts { poster: poster.then(|| Bitmap { width: 240, height: 320, rgba: vec![255; 240 * 320 * 4] }), groups: vec![PropGroup { title: "Book".into(), rows: vec![("Author".into(), "李 Анна".into()), ("ISBN".into(), "12345".into())] }] },
    );
    frame(&mut a);
    a
}

#[test]
fn inspector_facts_cover_opens_in_image_tools_and_returns_without_reloading() {
    let mut a = facts_preview(true);
    let b = a.preview.r.body;
    mouse(&mut a, (b.x + b.w / 2.0, b.y + 35.0), MouseButton::Left, 1);
    assert!(a.shows_image());
    frame(&mut a);
    press(&mut a, Key::Escape, NO);
    frame(&mut a);
    assert!(!a.shows_image() && a.pane_state().visible);
    assert!(requests(&mut a).is_empty());
    let mut a = facts_preview(false);
    a.focus = Focus::Preview;
    press(&mut a, Key::Enter, NO);
    assert!(!a.shows_image());
}

#[test]
fn inspector_facts_select_one_or_all_and_forget_the_selection_on_navigation() {
    let mut a = facts_preview(false);
    let row = a.accessibility().nodes.into_iter().find(|n| n.name == "Author" && n.value == "李 Анна").unwrap().bounds;
    mouse(&mut a, (row.x + row.w / 2.0, row.y + 5.0), MouseButton::Left, 1);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["李 Анна"]);
    let x = row.x + (row.w * 0.34).round().min(a.s(110.0));
    drag(&mut a, (x, row.y + 5.0), (x + 8.0, row.y + 5.0));
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["李"]);
    press(&mut a, Key::Down, Mods { shift: true, ..NO });
    assert!(copied(&mut a, Key::Char('C'), CTRL).0[0].contains("ISBN"));
    press(&mut a, Key::Char('A'), CTRL);
    let all = copied(&mut a, Key::Char('C'), CTRL).0;
    assert!(all[0].contains("Author") && all[0].contains("12345"));
    select(&mut a, "a.rs");
    frame(&mut a);
    assert!(copied(&mut a, Key::Char('C'), CTRL).0.is_empty());
}

#[test]
fn review_csv_select_all_keeps_empty_edge_cells() {
    let mut a = text_preview((1200, 780), "");
    let doc = preview::build_file(Kind::Text, b"csv", ",名\nx,".as_bytes());
    a.on_preview(a.preview.gen, PreviewData::Doc(doc));
    frame(&mut a);
    a.focus = Focus::Preview;
    press(&mut a, Key::Char('A'), CTRL);
    let expected = if a.caps.unix_paths { "\t名\nx\t" } else { "\t名\r\nx\t" };
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [expected]);
}

#[test]
fn review_dragging_document_text_replaces_card_selection() {
    let mut a = text_preview((1600, 780), "hello world");
    press(&mut a, Key::Char('I'), CTRL);
    frame(&mut a);
    let row = a.accessibility().nodes.into_iter().find(|n| n.value == r"C:\work\a.rs").unwrap().bounds;
    mouse(&mut a, (row.x + row.w / 2.0, row.y + 5.0), MouseButton::Left, 1);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [r"C:\work\a.rs"]);
    assert!(!a.preview.r.card.contains(spot_xy(&a, 0, 5).0, spot_xy(&a, 0, 5).1));
    click_spot(&mut a, (0, 5), MouseButton::Left, 1);
    assert!(!a.preview.look.card, "a click in the document closes the card and does nothing else");
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [r"C:\work\a.rs"]);
    frame(&mut a);
    drag_spots(&mut a, (0, 0), (0, 5));
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["hello"]);
}

#[test]
fn inspector_summary_precedes_the_code_without_entering_copied_text() {
    let mut a = text_preview((1080, 620), "one\ntwo");
    let tree = a.accessibility();
    let pane = tree.by_name(S::A11yRegionPreview.t()).unwrap();
    assert!(pane.children.iter().any(|&i| tree.nodes[i].name == "a.rs"));
    assert!(a.preview.doc.as_ref().unwrap().lines[0].y > 0.0);
    click_spot(&mut a, (0, 0), MouseButton::Left, 1);
    press(&mut a, Key::Char('A'), CTRL);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [if a.caps.unix_paths { "one\ntwo" } else { "one\r\ntwo" }]);
}

fn summarized_file(file: &str, doc: Doc, scale: f32) -> App {
    let mut a = fixture((1200, 750), file, scale);
    a.set_pane_state(PaneState { visible: true, right_w: 200.0, ..Default::default() });
    select(&mut a, file);
    frame(&mut a);
    let req = requests(&mut a).pop().unwrap();
    a.on_preview(req.gen, PreviewData::Doc(doc));
    frame(&mut a);
    a
}

#[test]
fn archive_preview_shows_real_sizes_and_modes_and_copies_filtered_paths() {
    use crate::a11y::Role;
    let mut rows = vec![preview::ArchiveRow { name: "bin".into(), dir: true, size: None, mode: Some(0o755) }];
    rows.extend((0..40).map(|k| preview::ArchiveRow { name: format!("file-{k}.txt"), dir: false, size: Some(3), mode: None }));
    let archive = preview::ArchivePreview { format: crate::archive::Format::TarZst, packed: 24, unpacked: Some(120), rows, truncated: false };
    for scale in [1.0, 1.5] {
        let mut a = summarized_file("backup.tar.zst", archive.clone().into_doc().unwrap(), scale);
        let tree = a.accessibility();
        assert_eq!(tree.by_name(S::PreviewSummarySavings.t()).unwrap().value, "80%");
        let grid = tree.nodes.iter().find(|n| n.role == Role::DataGrid && n.name.contains("Zstandard")).unwrap();
        assert!(grid.children.len() < 41);
        let dir = &tree.nodes[grid.children[1]];
        assert_eq!(dir.name, "bin");
        assert_eq!(dir.children.iter().map(|&i| tree.nodes[i].name.as_str()).collect::<Vec<_>>(), ["bin", "—", "0755"]);
        assert!(dir.children.iter().all(|&i| tree.nodes[i].bounds.right() <= a.preview.r.body.right() + 0.1));
        a.focus = Focus::Preview;
        press(&mut a, Key::PageDown, NO);
        frame(&mut a);
        assert!(a.preview.scroll > 0.0);
        a.open_inspector_filter();
        assert!(a.inspector_insert("file-13"));
        frame(&mut a);
        assert_eq!(a.preview.doc.as_ref().unwrap().shown, 1);
        a.preview.filtering = false;
        press(&mut a, Key::Char('A'), CTRL);
        assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["file-13.txt"]);
    }
}

#[test]
fn archive_preview_does_not_claim_savings_for_empty_unknown_or_expanded_payloads() {
    for (unpacked, saved) in [(None, "—"), (Some(0), "—"), (Some(1), "0%")] {
        let archive = preview::ArchivePreview { format: crate::archive::Format::Zip, packed: 32, unpacked, rows: Vec::new(), truncated: false };
        let mut a = summarized_file("sample.zip", archive.into_doc().unwrap(), 1.0);
        assert_eq!(a.accessibility().by_name(S::PreviewSummarySavings.t()).unwrap().value, saved);
        a.on_preview(a.preview.gen, PreviewData::Basic { poster: None, note: Some(Note::Message("broken".into())) });
        frame(&mut a);
        assert!(a.accessibility().by_name(S::PreviewSummarySavings.t()).is_none());
    }
}

#[test]
fn only_valid_delimited_tables_report_rows_and_columns() {
    for (name, ext, text) in [("items.CSV", "CSV", "a,b,c\n1,2,3"), ("items.tsv", "tsv", "a\tb\tc\n1\t2\t3")] {
        let mut a = summarized_file(name, preview::build_file(Kind::Text, ext.as_bytes(), text.as_bytes()), 1.0);
        let tree = a.accessibility();
        assert_eq!(tree.by_name(S::PreviewSummaryRows.t()).unwrap().value, "2");
        let pane = tree.by_name(S::A11yRegionPreview.t()).unwrap();
        let columns = pane.children.iter().map(|&i| &tree.nodes[i]).find(|n| n.name == S::PreviewSummaryColumns.t()).unwrap();
        assert_eq!(columns.value, "3");
        mouse(&mut a, (columns.bounds.x + 4.0, columns.bounds.y + 4.0), MouseButton::Left, 1);
        assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["3"]);
        press(&mut a, Key::Home, NO);
        assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["2"]);
        press(&mut a, Key::Escape, NO);
        press(&mut a, Key::Char('A'), CTRL);
        assert!(copied(&mut a, Key::Char('C'), CTRL).0[0].starts_with("a\tb\tc"));
        let bad = preview::build_file(Kind::Text, ext.as_bytes(), b"one column");
        a.on_preview(a.preview.gen, PreviewData::Doc(bad));
        frame(&mut a);
        assert!(a.accessibility().by_name(S::PreviewSummaryRows.t()).is_none());
    }
}

fn visual_preview(name: &str, data: PreviewData, group: Option<S>, rows: &[(S, &str)]) -> App {
    let mut a = fixture((900, 600), name, 1.0);
    a.set_pane_state(PaneState { visible: true, right_w: 200.0, ..Default::default() });
    select(&mut a, name);
    frame(&mut a);
    let req = requests(&mut a).pop().unwrap();
    a.on_preview(req.gen, data);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::PreviewFacts(r) if r.gen == req.gen)));
    a.on_preview(req.gen, PreviewData::Facts { poster: None, groups: vec![PropGroup { title: group.map_or_else(String::new, |s| s.t().to_owned()), rows: rows.iter().map(|(s, v)| (s.t().to_owned(), v.to_string())).collect() }] });
    frame(&mut a);
    a
}

fn check_summary(a: &mut App, label: S, expected: &str) {
    let tree = a.accessibility();
    let pane = tree.by_name(S::A11yRegionPreview.t()).unwrap();
    let field = pane.children.iter().map(|&k| &tree.nodes[k]).find(|n| n.name == label.t()).unwrap();
    assert_eq!(field.value, expected);
    assert!(field.bounds.y >= a.preview.r.body.y && field.bounds.bottom() < a.preview.r.body.y + 215.0);
    mouse(a, (field.bounds.x + 3.0, field.bounds.y + 3.0), MouseButton::Left, 1);
    assert_eq!(copied(a, Key::Char('C'), CTRL).0, [expected]);
    press(a, Key::Escape, NO);
}

#[test]
fn rich_image_keeps_original_dimensions_and_ignores_stale_facts() {
    let mut a = visual_preview("island.jpg", PreviewData::Image(video_frame(12)), None, &[(S::DetailsColumnDimensions, "4032 × 2688"), (S::DetailsColumnCameraModel, "R6"), (S::DetailsColumnDateTaken, "")]);
    a.on_preview(a.preview.gen + 1, PreviewData::Facts { poster: None, groups: Vec::new() });
    frame(&mut a);
    check_summary(&mut a, S::DetailsColumnDimensions, "4032 × 2688");
    check_summary(&mut a, S::PreviewSummaryCamera, "R6");
    assert!(!a.preview.fields.rows.is_empty());
    assert!(a.shows_image());
}

#[test]
fn rich_video_keeps_seek_and_volume_below_resolution() {
    let mut a = visual_preview("coast.mp4", PreviewData::Media { video: true, poster: None }, None, &[(S::FileinfoFieldResolution, "1920 × 1080")]);
    check_summary(&mut a, S::FileinfoFieldResolution, "1920 × 1080");
    let gen = a.preview.gen;
    a.on_hosted(HostEvent::Metadata { gen, rows: vec![(S::PreviewSummaryCodec, "H.264".into())] });
    a.on_hosted(HostEvent::Metadata { gen: gen + 1, rows: Vec::new() });
    frame(&mut a);
    check_summary(&mut a, S::PreviewSummaryCodec, "H.264");
    let r = a.preview.r;
    assert!(r.media.y > r.body.y && r.seek.w > 0.0 && r.volume.w > 0.0 && r.media.bottom() <= r.play.y);
}

#[test]
fn rich_audio_shows_artist_and_opens_the_cover_without_losing_playback() {
    let mut a = visual_preview("waves.mp3", PreviewData::Media { video: false, poster: Some(video_frame(4)) }, None, &[(S::DetailsColumnArtist, "North Coast"), (S::DetailsColumnAlbum, "Tides")]);
    check_summary(&mut a, S::PreviewSummaryArtist, "North Coast");
    a.preview_click(PaneHit::Play);
    press(&mut a, Key::Enter, NO);
    frame(&mut a);
    assert!(a.shows_cover());
    press(&mut a, Key::Escape, NO);
    frame(&mut a);
    assert!(a.preview.media.playing && a.preview_rect(PaneHit::Cover).is_some());
}

#[test]
fn rich_pdf_exposes_page_count_and_author_without_stealing_page_scroll() {
    let mut a = visual_preview("atlas.pdf", PreviewData::Pdf(preview::pdf::Document { pages: vec![None; 14], ..Default::default() }), None, &[(S::DetailsColumnAuthors, "Mira")]);
    check_summary(&mut a, S::FileinfoFieldPages, "14");
    check_summary(&mut a, S::DetailsColumnAuthors, "Mira");
    press(&mut a, Key::PageDown, NO);
    frame(&mut a);
    assert!(a.preview.scroll > 0.0);
}

#[test]
fn rich_book_places_authors_above_cover_and_keeps_details() {
    let mut a = visual_preview("harbour.epub", PreviewData::Basic { poster: Some(video_frame(4)), note: None }, Some(S::FileinfoSectionBook), &[(S::FileinfoFieldAuthors, "Mira"), (S::FileinfoFieldIsbn, "0123")]);
    check_summary(&mut a, S::FileinfoFieldAuthors, "Mira");
    assert!(a.preview_rect(PaneHit::Cover).unwrap().y > a.preview.r.body.y);
    assert_eq!(a.accessibility().by_name(S::FileinfoFieldIsbn.t()).unwrap().value, "0123");
}

#[test]
fn rich_program_surfaces_architecture_and_version_and_retains_other_fields() {
    let mut a = visual_preview("editor.exe", PreviewData::Basic { poster: None, note: None }, Some(S::FileinfoSectionProgram), &[(S::FileinfoFieldArchitecture, "x64"), (S::FileinfoFieldFileVersion, "1.7.2"), (S::FileinfoFieldSubsystem, "Console")]);
    assert!(a.accessibility().by_name(S::FileinfoFieldArchitecture.t()).unwrap().bounds.y < a.preview.r.body.y + 95.0);
    check_summary(&mut a, S::FileinfoFieldArchitecture, "x64");
    check_summary(&mut a, S::FileinfoFieldFileVersion, "1.7.2");
    let tree = a.accessibility();
    let mut versions = tree.nodes.iter().filter(|n| n.name == S::FileinfoFieldFileVersion.t());
    let row = versions.next().unwrap().bounds;
    assert!(versions.next().is_none());
    drag(&mut a, (row.right() - 50.0, row.y + 4.0), (row.right() - 20.0, row.y + 4.0));
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, ["1.7"]);
    assert_eq!(a.accessibility().by_name(S::FileinfoFieldSubsystem.t()).unwrap().value, "Console");
}

#[test]
fn rich_archive_elides_a_long_path_in_one_row_but_preserves_the_path() {
    let path = "usr/share/data/configuration.json";
    let rows = vec![preview::ArchiveRow { name: path.into(), dir: false, size: Some(124), mode: None }];
    let doc = preview::ArchivePreview { format: crate::archive::Format::Zip, packed: 40, unpacked: Some(124), rows, truncated: false }.into_doc().unwrap();
    let mut a = summarized_file("bundle.zip", doc, 1.0);
    let lay = a.preview.doc.as_ref().unwrap();
    assert_eq!(lay.lines.len(), 1);
    let b = a.preview.r.body;
    let hit = a.preview_hit(b.x + 24.0, b.y + lay.lines[0].y + 4.0).unwrap();
    assert_eq!(a.tip_text(hit).unwrap().line, path);
    assert!(a.accessibility().by_name(path).is_some());
    a.focus = Focus::Preview;
    press(&mut a, Key::Char('A'), CTRL);
    assert_eq!(copied(&mut a, Key::Char('C'), CTRL).0, [path]);
}

#[test]
fn restored_inspector_drags_from_the_visible_edge_at_each_dpi() {
    for dpi in [1.0, 1.25, 1.5, 2.0] {
        for (width, height) in [(640, 420), (560, 960), (1240, 360)] {
            for at in [InspectorAt::Below, InspectorAt::Right] {
                let mut a = fixture(((width as f32 * dpi) as u32, (height as f32 * dpi) as u32), "a.rs", dpi);
                a.animations = false;
                a.preview.look.at = at;
                a.set_pane_state(PaneState { visible: true, right_w: 2400.0, bottom_h: 2400.0, ..Default::default() });
                frame(&mut a);
                let before = a.preview.r.pane;
                let right = at == InspectorAt::Right;
                let (x, y) = if right { (before.x, before.y + before.h * 0.5) } else { (before.x + before.w * 0.5, before.y) };
                assert_eq!(a.hit(x, y), Hit::Preview(PaneHit::Split));
                let step = a.s(15.0);
                drag(&mut a, (x, y), if right { (x + step, y) } else { (x, y + step) });
                let after = a.preview.r.pane;
                let delta = if right { before.w - after.w } else { before.h - after.h };
                assert!((delta - step).abs() <= 1.0, "{dpi} {at:?} {before:?} {after:?}");
            }
        }
    }
}

fn canvas_fixture(pdf: bool, dpi: f32, size: (u32, u32), at: InspectorAt) -> App {
    let name = if pdf { "document.pdf" } else { "a.jpg" };
    let mut a = fixture(size, name, dpi);
    a.animations = false;
    a.preview.look.at = at;
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, name);
    frame(&mut a);
    let req = requests(&mut a).pop().unwrap();
    let data = if pdf {
        PreviewData::Pdf(preview::pdf::Document { pages: vec![Some(preview::pdf::Size { width: 612.0, height: 792.0 }); 4], ..Default::default() })
    } else {
        assert_eq!(req.px, preview::RASTER_PX);
        PreviewData::Image(Bitmap { width: 1439, height: 7435, rgba: vec![] })
    };
    a.on_preview(req.gen, data);
    a.focus = Focus::Preview;
    frame(&mut a);
    a
}

#[test]
fn the_device_limit_bounds_the_preview_request_and_pdf_atlas() {
    for limit in [2048, 4096, 8192, 16384] {
        let mut a = app((1200, 800));
        let mut g = Gfx::new(Mono, 2048);
        g.set_texture_limit(limit);
        a.set_pane_state(PaneState { visible: true, ..Default::default() });
        select(&mut a, "b.png");
        a.frame(&mut g, Instant::now());
        assert_eq!(requests(&mut a).pop().unwrap().px, limit.min(preview::RASTER_PX));
        let side = limit.min(crate::thumbs::THUMB_ATLAS);
        let pixels = vec![255; 512 * 512 * 4];
        for i in 1..=(side / 512).pow(2) {
            assert!(g.thumbs.insert(i as u64, 512, 512, &pixels));
            let (slot, _) = g.thumbs.uploads.rects[0];
            assert!(slot.x + 512 <= side && slot.y + 512 <= side);
            g.thumbs.uploads.clear();
        }
        assert!(!g.thumbs.insert(100, 512, 512, &pixels));
    }
}

#[test]
fn down_in_a_fitted_image_selects_the_next_file() {
    let mut a = canvas_fixture(false, 1.0, (1200, 800), InspectorAt::Right);
    let b = a.preview.canvas();
    mouse(&mut a, (b.x + b.w * 0.5, b.y + b.h * 0.5), MouseButton::Left, 1);
    assert_eq!(a.focus, Focus::Preview);
    assert_eq!(a.preview.hmax, 0.0);
    assert!(a.preview.extent <= a.preview.r.body.h);
    press(&mut a, Key::Down, NO);
    let view = a.tab_mut().view.as_mut().unwrap();
    let next = view.find(b"b.png").unwrap();
    assert_eq!(view.focus, Some(next));
}

#[test]
fn down_in_a_zoomed_image_pans_instead_of_changing_files() {
    let mut a = canvas_fixture(false, 1.0, (1200, 800), InspectorAt::Right);
    press(&mut a, Key::Char('1'), CTRL);
    frame(&mut a);
    let before = a.tab().view.as_ref().unwrap().focus;
    let top = a.preview.scroll;
    press(&mut a, Key::Down, NO);
    assert!(a.preview.scroll > top);
    assert_eq!(a.tab().view.as_ref().unwrap().focus, before);
}

#[test]
fn inspector_canvas_preserves_pointer_scrolls_and_clamps_both_axes() {
    for pdf in [false, true] {
        for (size, dpi, at) in [((1080, 730), 1.0, InspectorAt::Right), ((820, 1240), 1.25, InspectorAt::Below), ((1590, 540), 1.5, InspectorAt::Right), ((1280, 920), 2.0, InspectorAt::Below)] {
            let mut a = canvas_fixture(pdf, dpi, size, at);
            let b = a.preview.canvas();
            let (x, y) = (b.x + b.w * 0.43, b.y + b.h * 0.52);
            assert!(b.h > 0.0 && b.w > 0.0);
            let tools = a.preview.r.tools;
            let mut buttons: Vec<_> = a.preview.buttons.iter().map(|(r, _)| *r).filter(|r| r.y >= tools.y && r.bottom() <= tools.bottom()).collect();
            buttons.sort_by(|l, r| l.x.total_cmp(&r.x));
            assert!(buttons.len() >= 8, "{tools:?} {buttons:?}");
            assert!(buttons.windows(2).all(|pair| pair[0].right() <= pair[1].x));
            for r in buttons {
                let gap = r.y - tools.y - a.s(2.0);
                assert!(gap >= a.s(2.0) && (gap - (tools.bottom() - r.bottom() - a.s(2.0))).abs() <= 1.0);
                assert!(r.x > tools.x && r.right() < tools.right());
            }
            mouse(&mut a, (x, y), MouseButton::Left, 2);
            assert_eq!(a.preview.look.scale, Scale::Original);
            press(&mut a, Key::Char('='), CTRL);
            press(&mut a, Key::Char('='), CTRL);
            frame(&mut a);
            let r = a.preview.viewport(dpi);
            let point = ((x - r.x) / r.w, (y - r.y) / r.h);
            a.on_event(&Event::MouseMove { x, y }, Instant::now());
            a.mods = CTRL;
            a.on_event(&Event::Wheel { dx: 0.0, dy: 1.0 }, Instant::now());
            let next = a.preview.viewport(dpi);
            assert!((next.w / r.w - ZOOM_STEP).abs() < 0.002);
            assert!((next.x + point.0 * next.w - x).abs() < 2.0, "{r:?} {next:?}");
            assert!((next.y + point.1 * next.h - y).abs() < if pdf { 12.0 } else { 2.0 });
            a.mods = NO;
            frame(&mut a);
            assert_eq!(a.cursor, CursorIcon::Hand);
            assert_eq!(a.bar_at(b.right() + 2.0, y), Some(false));
            assert_eq!(a.bar_at(x, b.bottom() + 2.0), Some(true));
            drag(&mut a, (x, y), (x + 30000.0, y + 30000.0));
            assert_eq!((a.preview.hscroll, a.preview.scroll), (0.0, 0.0));
            drag(&mut a, (x, y), (x - 28.0, y - 19.0));
            assert_eq!((a.preview.hscroll, a.preview.scroll), (28.0, 19.0));
            press(&mut a, Key::Right, NO);
            assert!(a.preview.hscroll > 28.0);
            a.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
            assert!(a.preview.scroll > 19.0);
            let (left, top) = (a.preview.hscroll, a.preview.scroll);
            a.mods.shift = true;
            a.on_event(&Event::Wheel { dx: 0.0, dy: -0.25 }, Instant::now());
            assert!(a.preview.hscroll > left);
            assert_eq!(a.preview.scroll, top);
            let shifted = a.preview.hscroll;
            a.mods.shift = false;
            a.on_event(&Event::Wheel { dx: -0.25, dy: 0.25 }, Instant::now());
            assert!(a.preview.hscroll < shifted && a.preview.scroll < top);
            drag(&mut a, (x, b.bottom() + 2.0), (b.right() + 30.0, b.bottom() + 2.0));
            assert_eq!(a.preview.hscroll, a.preview.hmax);
            drag(&mut a, (b.right() + 2.0, y), (b.right() + 2.0, b.bottom() + 30.0));
            assert_eq!(a.preview.scroll, a.preview.extent - a.preview.r.body.h);
            press(&mut a, Key::Char('0'), CTRL);
            assert_eq!(a.preview.look.scale, Scale::Fit);
            assert_eq!(a.preview.hmax, 0.0);
            press(&mut a, Key::Char('1'), CTRL);
            assert_eq!(a.preview.factor(dpi), 1.0);
        }
    }
}

#[test]
fn changing_pdf_scale_replaces_visible_tiles_and_rejects_old_responses() {
    let mut a = canvas_fixture(true, 1.5, (1800, 1200), InspectorAt::Right);
    let tiles = |a: &mut App| a.drain_effects().filter_map(|e| if let Effect::PreviewPdfPage { req, tile: Some(tile), .. } = e { Some((req, tile)) } else { None }).collect::<Vec<_>>();
    let old = tiles(&mut a);
    assert!(!old.is_empty() && old[0].0.px > 512);
    press(&mut a, Key::Char('='), CTRL);
    frame(&mut a);
    let new = tiles(&mut a);
    assert!(!new.is_empty() && new[0].1.width > old[0].1.width);
    assert!(old.iter().all(|(r, _)| !r.cancel.is_current(r.gen)));
    let mut g = Gfx::new(Mono, 2048);
    let result = || Some(Bitmap { width: 512, height: 512, rgba: vec![255; 512 * 512 * 4] });
    a.on_pdf_page(&mut g, old[0].0.gen, 1, result());
    assert!(g.thumbs.is_empty());
    a.on_pdf_page(&mut g, new[0].0.gen, 1, result());
    assert_eq!(g.thumbs.len(), 1);
}

#[test]
fn fallback_keeps_the_last_cover_until_the_new_facts_arrive_or_time_out() {
    for handler in [false, true] {
        let mut a = facts_preview(true);
        let rev = a.preview_image().0;
        add_file(&mut a, "next.fb2");
        select(&mut a, "next.fb2");
        let mut g = Gfx::new(Mono, 2048);
        let now = Instant::now();
        a.frame(&mut g, now);
        let req = requests(&mut a).pop().unwrap();
        assert!(a.preview.holding && a.preview_image().0 == rev);
        a.on_preview(req.gen, if handler { PreviewData::Handler("unavailable".into()) } else { PreviewData::Basic { poster: None, note: None } });
        a.frame(&mut g, now + Duration::from_millis(10));
        assert!(a.preview.holding && a.preview_rect(PaneHit::Cover).is_none());
        if handler {
            a.on_hosted(HostEvent::Failed { gen: req.gen, message: "failure".into() });
            a.frame(&mut g, now + Duration::from_millis(20));
            assert!(a.preview.holding);
            a.frame(&mut g, now + Duration::from_millis(500));
        } else {
            a.on_preview(req.gen, PreviewData::Facts { poster: None, groups: vec![] });
            a.frame(&mut g, now + Duration::from_millis(20));
        }
        assert!(!a.preview.holding && a.preview_image().1.is_none());
        assert_eq!(a.preview.subject.as_ref().unwrap().title, "next.fb2");
    }
}

#[test]
fn pdf_zoom_keeps_a_page_under_the_new_tiles_without_loading_text() {
    for measured in [true, false] {
        let mut a = fixture((1300, 750), "paper.pdf", 1.0);
        let mut g = Gfx::new(Mono, 2048);
        a.set_pane_state(PaneState { visible: true, ..Default::default() });
        select(&mut a, "paper.pdf");
        a.frame(&mut g, Instant::now());
        let req = requests(&mut a).pop().unwrap();
        let size = measured.then_some(preview::pdf::Size { width: 600.0, height: 900.0 });
        a.on_preview(req.gen, PreviewData::Pdf(preview::pdf::Document { pages: vec![size], ..Default::default() }));
        a.frame(&mut g, Instant::now());
        let base = a
            .drain_effects()
            .find_map(|e| match e {
                Effect::PreviewPdfPage { req, tile: None, .. } => Some(req),
                _ => None,
            })
            .unwrap();
        assert_eq!(base.px, preview::pdf::PAGE_PX);
        a.on_pdf_page(&mut g, base.gen, 1, Some(Bitmap { width: 340, height: 512, rgba: vec![255; 340 * 512 * 4] }));
        let theme = *a.theme();
        a.focus = Focus::Preview;
        let mut previous_tile = false;
        for _ in 0..3 {
            press(&mut a, Key::Char('='), CTRL);
            g.dl.instances.clear();
            a.draw_pdf(&mut g, &theme);
            let area = a.preview.viewport(a.scale);
            assert!(g.dl.instances.iter().all(|i| i.kind == crate::render::kind::THUMB));
            assert_eq!(g.dl.instances[0].rect[2], area.w);
            if previous_tile {
                assert!(g.dl.instances.len() > 1);
            }
            let (gen, tile) = a
                .drain_effects()
                .find_map(|e| match e {
                    Effect::PreviewPdfPage { req, tile: Some(tile), .. } => Some((req.gen, tile)),
                    _ => None,
                })
                .unwrap();
            let (width, height) = tile.dimensions().unwrap();
            a.on_pdf_page(&mut g, gen, 1, Some(Bitmap { width, height, rgba: vec![255; (width * height * 4) as usize] }));
            previous_tile = true;
        }
    }
}

#[test]
fn rapid_arrow_navigation_keeps_the_last_rendered_mixed_preview() {
    let entries = [("docs", attr::DIR), ("a.png", 0), ("b.pdf", 0), ("c.fb2", 0), ("d.epub", 0), ("e.md", 0), ("f.png", 0), ("g.fb2", 0)];
    let mut a = listing_fixture((1280, 800), 1.0, entries);
    let mut g = Gfx::new(Mono, 2048);
    a.animations = false;
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "docs");
    let start = Instant::now().checked_sub(HOLD_PREVIEW_FOR * 2).unwrap();
    for (index, (name, _)) in entries.into_iter().enumerate() {
        let now = start + Duration::from_millis(index as u64 * 24);
        if index != 0 {
            press(&mut a, Key::Down, NO);
        }
        a.frame(&mut g, now);
        assert_eq!(a.preview.subject.as_ref().unwrap().title, name);
        if index > 0 {
            assert!(a.preview.holding, "{name}");
            let previous = a.preview.previous.as_ref().unwrap();
            assert_eq!(previous.subject.as_ref().unwrap().title, entries[if index == 7 { 5 } else { index - 1 }].0);
            assert_eq!(a.preview.extent, 0.0);
            assert!(!a.drain_effects().any(|e| matches!(e, Effect::PreviewPdfPage { .. })));
        }
        let gen = a.preview.gen;
        let data = match name {
            "docs" => PreviewData::Folder(preview::FolderSummary::default().finish(false)),
            "a.png" => PreviewData::Image(Bitmap { width: 40, height: 80, rgba: vec![255; 40 * 80 * 4] }),
            "b.pdf" => PreviewData::Pdf(preview::pdf::Document { pages: vec![None], ..Default::default() }),
            "e.md" => PreviewData::Doc(preview::build(Kind::Markdown, b"# Title")),
            "f.png" => continue,
            _ => PreviewData::Basic { poster: None, note: None },
        };
        a.on_preview(gen, data);
        a.frame(&mut g, now + Duration::from_millis(6));
        if name == "b.pdf" {
            assert!(a.preview.holding && a.preview_image().1.is_some());
            let ask = a
                .drain_effects()
                .find_map(|e| match e {
                    Effect::PreviewPdfPage { req, tile: None, .. } => Some(req),
                    _ => None,
                })
                .unwrap();
            a.on_pdf_page(&mut g, ask.gen, 1, Some(Bitmap { width: 32, height: 48, rgba: vec![255; 32 * 48 * 4] }));
        } else if matches!(name, "c.fb2" | "d.epub" | "g.fb2") {
            assert!(a.preview.holding);
            a.on_preview(gen, PreviewData::Facts { poster: None, groups: vec![] });
        }
        a.frame(&mut g, now + Duration::from_millis(12));
        assert!(!a.preview.holding, "{name}");
        a.drain_effects().for_each(drop);
    }
}

fn structured(file: &str, data: &[u8], size: (u32, u32), scale: f32) -> App {
    let mut a = fixture(size, file, scale);
    a.animations = false;
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, file);
    frame(&mut a);
    let req = requests(&mut a).pop().unwrap();
    let preview = if preview::is_json(req.kind) { PreviewData::Json(preview::json::parse(data, b"json", || true).unwrap()) } else { PreviewData::Doc(preview::html::build(data, false, || true).unwrap()) };
    a.on_preview(req.gen, preview);
    frame(&mut a);
    a
}

fn json_view(a: &App) -> &json_tree::View {
    let Content::Json(v) = &a.preview.content else { panic!() };
    v
}

#[test]
fn json_folding_stops_before_an_expanded_sibling() {
    let mut a = structured("a.json", br#"{"a":[1],"b":[2,3,4,5]}"#, (1280, 900), 1.0);
    let r = a.preview_rect(PaneHit::JsonRow(1)).unwrap();
    mouse(&mut a, (r.x + 80.0, r.y + 8.0), MouseButton::Left, 2);
    assert_eq!(json_view(&a).rows(), [0, 1, 3, 4, 5, 6, 7]);
    press(&mut a, Key::Right, NO);
    assert_eq!(json_view(&a).rows(), [0, 1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn filtered_json_keeps_one_row_buffer_until_a_branch_is_collapsed() {
    let mut a = structured("a.json", br#"{"a":[11,2],"b":[11,3]}"#, (1280, 900), 1.0);
    let before = json_view(&a).retained_bytes();
    a.open_inspector_filter();
    a.inspector_insert("11");
    let job = a.drain_effects().find_map(|e| if let Effect::FilterJson(f) = e { Some(f) } else { None }).unwrap();
    let rows = job.run().unwrap();
    let bytes = rows.capacity() * size_of::<u32>();
    a.on_json_rows(job.gen, rows);
    assert_eq!(json_view(&a).retained_bytes(), before + bytes);
    assert_eq!(json_view(&a).rows(), [0, 1, 2, 4, 5]);
    let gen = a.preview.gen;
    for (id, expected) in [(1, &[0, 1, 4, 5][..]), (0, &[0]), (0, &[0, 1, 4, 5]), (1, &[0, 1, 2, 4, 5])] {
        a.json_action(gen, id, true);
        assert_eq!(json_view(&a).rows(), expected);
    }
    a.on_json_rows(job.gen, Vec::new());
    assert!(json_view(&a).rows().is_empty());
    assert_eq!(json_view(&a).retained_bytes(), before);
}

#[test]
fn json_tree_click_navigation_copy_filter_and_escape() {
    let mut a = structured("a.json", br#"{"items":[{"name":"Alice","other":1},true],"end":null}"#, (1280, 900), 1.0);
    assert_eq!(json_view(&a).rows(), [0, 1, 2, 5, 6]);
    assert!(a.preview_rect(PaneHit::Pretty).is_none());
    let root = a.preview_rect(PaneHit::JsonRow(0)).unwrap();
    mouse(&mut a, (root.x + 8.0, root.y + 8.0), MouseButton::Left, 1);
    frame(&mut a);
    assert_eq!(json_view(&a).rows(), [0]);
    let tree = a.accessibility();
    let item = tree.nodes.iter().find(|n| n.name == "$: {2}").unwrap();
    assert_eq!((item.role, item.level, item.expanded), (crate::a11y::Role::TreeItem, Some(1), Some(false)));
    press(&mut a, Key::Right, NO);
    press(&mut a, Key::Right, NO);
    press(&mut a, Key::Down, NO);
    assert_eq!(json_view(&a).selected, Some(2));
    press(&mut a, Key::Enter, NO);
    press(&mut a, Key::Right, NO);
    assert_eq!(json_view(&a).selected, Some(3));
    frame(&mut a);
    assert_eq!(a.accessibility().by_name("name: \"Alice\"").unwrap().level, Some(4));
    press(&mut a, Key::Char('C'), Mods { ctrl: true, ..NO });
    let r = a.preview_rect(PaneHit::JsonRow(3)).unwrap();
    mouse(&mut a, (r.x + 98.0, r.y + 8.0), MouseButton::Right, 1);
    assert_eq!(a.menu, [Cmd::JsonCopy(JsonCopy::Value), Cmd::JsonCopy(JsonCopy::Key), Cmd::JsonCopy(JsonCopy::Path)]);
    a.menu_command(1, Instant::now());
    a.menu_command(2, Instant::now());
    let copied: Vec<_> = a.drain_effects().filter_map(|e| if let Effect::SetClipboard(s) = e { Some(s) } else { None }).collect();
    assert_eq!(copied, ["Alice", "name", "$.items[0].name"]);
    press(&mut a, Key::Left, NO);
    press(&mut a, Key::Left, NO);
    assert_eq!(json_view(&a).rows(), [0, 1, 2, 5, 6]);
    press(&mut a, Key::End, NO);
    assert_eq!(json_view(&a).selected, Some(6));
    press(&mut a, Key::Home, NO);
    assert_eq!(json_view(&a).selected, Some(0));
    frame(&mut a);
    let r = a.preview_rect(PaneHit::JsonRow(1)).unwrap();
    mouse(&mut a, (r.x + 96.0, r.y + 8.0), MouseButton::Left, 2);
    frame(&mut a);
    assert_eq!(json_view(&a).rows(), [0, 1, 6]);
    a.open_inspector_filter();
    a.inspector_insert("ali");
    a.inspector_insert("CE");
    let mut jobs = a.drain_effects().filter_map(|e| if let Effect::FilterJson(f) = e { Some(f) } else { None }).collect::<Vec<_>>();
    assert_eq!(jobs.len(), 2);
    assert!(jobs[0].run().is_none());
    let job = jobs.pop().unwrap();
    a.on_json_rows(job.gen, job.run().unwrap());
    a.on_json_rows(jobs[0].gen, vec![]);
    frame(&mut a);
    assert_eq!(json_view(&a).rows(), [0, 1, 2, 3]);
    press(&mut a, Key::Escape, NO);
    assert_eq!(json_view(&a).rows(), [0, 1, 6]);
    frame(&mut a);
    let r = a.preview_rect(PaneHit::JsonRow(1)).unwrap();
    mouse(&mut a, (r.x + 96.0, r.y + 8.0), MouseButton::Left, 1);
    press(&mut a, Key::Escape, NO);
    assert_eq!(json_view(&a).selected, None);
    press(&mut a, Key::Down, NO);
    assert_eq!(a.subject().unwrap().title, "b.png");
}

#[test]
fn structured_preview_keeps_source_fixed_and_file_arrows_unclaimed() {
    for (name, input) in [("a.html", "<p>text <a href='https://example.org'>read</a>"), ("a.json", r#"{"k":true}"#)] {
        for (size, scale) in [((1280, 900), 1.0), ((1050, 760), 1.5)] {
            let mut a = structured(name, input.as_bytes(), size, scale);
            a.preview.look.at = InspectorAt::Right;
            a.preview.state.right_w = 210.0;
            frame(&mut a);
            let r = a.preview_rect(PaneHit::Source).unwrap();
            let click = |a: &mut App| {
                mouse(a, (r.x + r.w / 2.0, r.y + r.h / 2.0), MouseButton::Left, 1);
                frame(a);
            };
            click(&mut a);
            let req = requests(&mut a).pop().unwrap();
            assert_eq!(req.kind, Kind::Source);
            a.on_preview(req.gen, PreviewData::Doc(preview::build(preview::kind_of(name.as_bytes()), input.as_bytes())));
            frame(&mut a);
            assert_eq!(a.preview_rect(PaneHit::Source), Some(r));
            assert!(a.preview_rect(PaneHit::Tool(PaneTool::Wrap)).unwrap().x > r.right());
            assert_eq!(a.pretty_available(), name == "a.json");
            click(&mut a);
            assert!(requests(&mut a).is_empty());
            assert_eq!(a.preview_rect(PaneHit::Source), Some(r));
            assert!(!a.pretty_available());
            assert_eq!(a.focus, Focus::Preview);
            press(&mut a, Key::Down, NO);
            assert_eq!(a.subject().unwrap().title, "b.png");
        }
    }
}

#[test]
fn json_virtualizes_large_arrays_and_scrolls_to_the_selected_item() {
    let input = format!("[{}\"{}\"]", "1,".repeat(200_000), "x".repeat(300));
    let mut a = structured("a.json", input.as_bytes(), (1440, 900), 1.25);
    let r = a.preview_rect(PaneHit::JsonRow(0)).unwrap();
    mouse(&mut a, (r.x + 80.0, r.y + 5.0), MouseButton::Left, 1);
    press(&mut a, Key::End, NO);
    frame(&mut a);
    assert!(a.preview.scroll > 1_000_000.0);
    assert!(a.preview.buttons.len() < 100);
    assert!(a.preview_rect(PaneHit::JsonRow(200_001)).is_some());
    assert!(a.json_tip(200_001).unwrap().contains(&"x".repeat(300)));
    assert!(a.accessibility().nodes.iter().filter(|n| n.level.is_some()).count() < 50);
    let old = a.settings.opts.inspector_size;
    a.hover = Hit::Preview(PaneHit::JsonRow(200_001));
    a.preview_wheel(0.0, 1.0, true, Instant::now());
    assert!(a.settings.opts.inspector_size > old);
}

#[test]
fn html_link_has_an_inert_address_tip_and_text_zooms() {
    let mut a = structured("a.html", b"<p><a href='file:///nothing'>read</a> more", (1200, 900), 1.0);
    let h = PaneHit::HtmlLink(0);
    let r = a.preview_rect(h).unwrap();
    assert_eq!(a.html_link_tip(0).as_deref(), Some("file:///nothing"));
    mouse(&mut a, (r.x + 3.0, r.y + 3.0), MouseButton::Left, 1);
    a.hover = Hit::Preview(h);
    a.preview_wheel(0.0, 3.0, true, Instant::now());
    frame(&mut a);
    let Content::Doc(d) = &a.preview.content else { panic!() };
    let font = run_font(&d.runs[0], Block::Body, 1.0, crate::ui::options::mono_px(a.settings.opts.inspector_size));
    assert!(font.px() > 13.0);
}

#[test]
fn equally_sized_selections_refresh_the_inspector() {
    let mut a = listing_fixture((1200, 700), 1.0, [("a.jpg", 0), ("b.JPG", 0), ("x.txt", 0), ("y.txt", 0)]);
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "a.jpg");
    let v = a.tab_mut().view.as_mut().unwrap();
    let next = v.find(b"b.JPG").unwrap();
    v.set_selected(next, true);
    frame(&mut a);
    let first = a.preview.types.clone();
    assert_eq!(first.len(), 1);
    a.tab_mut().view.as_mut().unwrap().invert_selection();
    frame(&mut a);
    assert_ne!(a.preview.types, first);
    assert_eq!(a.preview.types[0].count, 2);
}
#[test]
fn folders_and_extensionless_files_have_distinct_types() {
    let mut a = listing_fixture((1200, 700), 1.0, [("dir", attr::DIR), ("README", 0)]);
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    press(&mut a, Key::Char('A'), Mods { ctrl: true, ..Mods::default() });
    frame(&mut a);
    assert_eq!(a.preview.types.len(), 2);
    assert_ne!(a.preview.types[0].dir, a.preview.types[1].dir);
}

#[test]
fn tags_in_the_basic_view_can_be_clicked_and_do_not_catch_the_wheel() {
    use crate::tags::{TagRequest, TagStore, Tags, COLORS};
    let mut a = app((1200, 260));
    let mut store = TagStore { tags: Vec::new(), files: Default::default() };
    store.add("Work", COLORS[0].1).unwrap();
    store.add("Old", COLORS[1].1).unwrap();
    a.set_tags(Arc::new(Tags::new(1, &store, &Default::default())));
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "c.docx");
    frame(&mut a);
    let gen = requests(&mut a).pop().unwrap().gen;
    a.on_preview(gen, PreviewData::Basic { poster: None, note: None });
    let rows = (0..20).map(|i| (format!("Field {i}"), "value".to_owned())).collect();
    a.on_preview(gen, PreviewData::Facts { poster: None, groups: vec![PropGroup { title: "Book".into(), rows }] });
    frame(&mut a);
    a.preview.scroll = 60.0;
    frame(&mut a);
    a.drain_effects().for_each(drop);
    let click = |a: &mut App, hit: PaneHit| {
        let r = a.preview_rect(hit).unwrap();
        mouse(a, (r.x + r.w / 2.0, r.y + r.h / 2.0), MouseButton::Left, 1);
    };
    click(&mut a, PaneHit::Tag(1));
    let set: Vec<TagRequest> = a.drain_effects().filter_map(|e| if let Effect::Tags(r) = e { Some(r) } else { None }).collect();
    assert_eq!(set, [TagRequest::Set { items: vec![FsPath::parse(r"C:\work\c.docx").unwrap()], tag: 1, on: true }]);
    let r = a.preview_rect(PaneHit::Tag(0)).unwrap();
    a.on_event(&Event::MouseMove { x: r.x + 4.0, y: r.y + 4.0 }, Instant::now());
    assert_eq!(a.hover, Hit::Preview(PaneHit::Tag(0)));
    let before = a.preview.scroll;
    assert!(a.preview_wheel(0.0, -1.0, false, Instant::now()));
    assert!(a.preview.scroll > before, "the wheel over a tag scrolls the text under it");
    a.preview.scroll = f32::MAX;
    frame(&mut a);
    frame(&mut a);
    assert!(a.preview.scroll > 60.0 && a.preview_rect(PaneHit::Tag(0)).is_none(), "a tag scrolled out of sight takes no clicks");
    a.preview.scroll = 60.0;
    frame(&mut a);
    click(&mut a, PaneHit::NewTag);
    assert!(a.nav.palette.is_some());
    a.nav.palette = None;
    a.preview_click(PaneHit::Title);
    frame(&mut a);
    assert!(a.preview_rect(PaneHit::Tag(0)).is_none(), "the card shows its own tags");
    assert_eq!(a.preview.chips.len(), 3);
}

#[derive(Default)]
struct Logged(Vec<String>);

impl TextBackend for Logged {
    fn shape(&mut self, text: &str, style: FontStyle, out: &mut ShapedText) {
        self.0.push(text.to_owned());
        Mono.shape(text, style, out);
    }
    fn rasterize(&mut self, key: GlyphKey, out: &mut GlyphBitmap) -> bool {
        Mono.rasterize(key, out)
    }
    fn metrics(&mut self, style: FontStyle) -> FontMetrics {
        Mono.metrics(style)
    }
}

fn drawn(a: &mut App) -> Vec<String> {
    let mut g = Gfx::new(Logged::default(), 2048);
    a.frame(&mut g, Instant::now());
    g.text.0
}

#[test]
fn an_active_inspector_filter_stays_in_sight_after_enter_and_names_an_empty_result() {
    let mut a = text_preview((1200, 700), "alpha\nbeta");
    a.animations = false;
    a.prefs.status_bar = false;
    a.open_inspector_filter();
    assert!(a.inspector_insert("beta"));
    press(&mut a, Key::Enter, NO);
    frame(&mut a);
    assert_eq!(a.focus, Focus::List);
    assert!(a.preview.r.foot.h > 0.0 && a.preview.r.filter.w > 0.0);
    assert!(a.preview_rect(PaneHit::FilterClear).is_some());
    select(&mut a, "docs");
    frame(&mut a);
    let mut f = FolderSummary::default();
    f.add(b"other.txt", false, false, 1, 0);
    a.on_preview(a.preview.gen, PreviewData::Folder(f.finish(true)));
    let text = drawn(&mut a);
    assert!(text.iter().any(|s| s == S::SearchNoMatch.t()) && text.iter().all(|s| s != S::PreviewFolderEmpty.t()), "{text:?}");
    a.on_preview(a.preview.gen, PreviewData::Folder(FolderSummary::default().finish(true)));
    assert!(drawn(&mut a).iter().any(|s| s == S::PreviewFolderEmpty.t()));
    a.on_preview(a.preview.gen, PreviewData::Doc(preview::text_doc("gamma", None)));
    assert!(drawn(&mut a).iter().any(|s| s == S::PreviewFilterNoMatch.t()));
    a.on_preview(a.preview.gen, PreviewData::Image(Bitmap { width: 2, height: 1, rgba: vec![255; 8] }));
    frame(&mut a);
    frame(&mut a);
    assert_eq!(a.preview.r.foot.h, 0.0, "a picture has nothing to filter");
    a.on_preview(a.preview.gen, PreviewData::Doc(preview::text_doc("gamma", None)));
    frame(&mut a);
    frame(&mut a);
    let cross = a.preview_rect(PaneHit::FilterClear).unwrap();
    mouse(&mut a, (cross.x + cross.w / 2.0, cross.y + cross.h / 2.0), MouseButton::Left, 1);
    frame(&mut a);
    assert!(a.preview.filter.is_none() && a.preview.r.foot.h == 0.0);
    a.open_inspector_filter();
    press(&mut a, Key::Enter, NO);
    frame(&mut a);
    assert_eq!(a.preview.r.foot.h, 0.0, "an empty filter leaves with the focus");
}

#[test]
fn a_folder_longer_than_its_preview_says_so() {
    for extra in [0, 1] {
        let mut a = app((1200, 700));
        a.set_pane_state(PaneState { visible: true, ..Default::default() });
        select(&mut a, "docs");
        frame(&mut a);
        let mut f = FolderSummary::default();
        for i in 0..preview::FOLDER_ROWS + extra {
            f.add(format!("{i}.txt").as_bytes(), false, false, 1, 0);
        }
        a.on_preview(a.preview.gen, PreviewData::Folder(f.finish(true)));
        frame(&mut a);
        a.preview.scroll = a.preview.extent;
        frame(&mut a);
        let partial = |a: &mut App| drawn(a).iter().any(|s| s == S::PreviewSummaryPartial.t());
        assert_eq!(partial(&mut a), extra == 1);
        a.open_inspector_filter();
        assert!(a.inspector_insert("missing"));
        assert_eq!(partial(&mut a), extra == 1);
        assert!(drawn(&mut a).iter().any(|s| s == S::SearchNoMatch.t()));
    }
}

fn rewrite(a: &mut App, name: &str, size: u64) {
    let t = a.tab();
    let snap = t.view.as_ref().unwrap().snap().clone();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for (i, e) in snap.listing.entries.iter().enumerate() {
        let n = snap.listing.name(i as u32);
        let size = if n == name.as_bytes() { size } else { e.size };
        let i = listing.push(n, Meta { attrs: e.attrs, size, modified: e.modified, ..Default::default() });
        keys.push(listing.name(i));
    }
    t.slot.publish(Arc::new(DirSnapshot { gen: snap.gen, path: snap.path.clone(), listing, keys, order: snap.order.clone(), view: snap.view, done: true, error: None, elapsed: Duration::from_millis(1) }));
    a.poll();
    select(a, name);
}

#[test]
fn a_file_written_while_it_is_shown_keeps_its_place_and_its_source_view() {
    let long = (0..500).map(|i| format!("line {i}\n")).collect::<String>();
    let mut a = fixture((1200, 700), "notes.md", 1.0);
    a.set_pane_state(PaneState { visible: true, ..Default::default() });
    select(&mut a, "notes.md");
    frame(&mut a);
    a.preview.source_override = Some(true);
    frame(&mut a);
    let answer = |a: &mut App, text: &str| {
        let gen = requests(a).pop().expect("a new version is read again").gen;
        a.on_preview(gen, PreviewData::Doc(preview::text_doc(text, None)));
        frame(a);
    };
    answer(&mut a, &long);
    a.preview.scroll = 700.0;
    frame(&mut a);
    rewrite(&mut a, "notes.md", 200);
    frame(&mut a);
    answer(&mut a, &long);
    assert_eq!((a.preview.scroll, a.preview.source), (700.0, true));
    rewrite(&mut a, "notes.md", 300);
    a.frame(&mut Gfx::new(Mono, 2048), Instant::now() + Duration::from_secs(2));
    assert!(matches!(a.preview.content, Content::Loading));
    a.drain_effects().for_each(drop);
    rewrite(&mut a, "notes.md", 400);
    frame(&mut a);
    answer(&mut a, &long);
    assert_eq!(a.preview.scroll, 700.0, "two writes before an answer keep the place too");
    rewrite(&mut a, "notes.md", 10);
    frame(&mut a);
    let gen = requests(&mut a).pop().unwrap().gen;
    a.on_preview(gen, PreviewData::Doc(preview::text_doc("short", None)));
    assert!(a.frame(&mut Gfx::new(Mono, 2048), Instant::now()), "a shorter text needs one more frame to come into sight");
    assert_eq!(a.preview.scroll, 0.0);
    a.preview_click(PaneHit::Source);
    frame(&mut a);
    answer(&mut a, &long);
    a.preview.scroll = 300.0;
    a.preview_click(PaneHit::Source);
    frame(&mut a);
    assert_eq!(a.preview.scroll, 0.0, "another view starts at its top");
    for _ in 0..2 {
        a.reload_preview();
        frame(&mut a);
        answer(&mut a, &long);
        assert_eq!(a.preview.scroll, 0.0, "a preview replaced on request starts at its top");
        a.preview.scroll = 300.0;
    }
    select(&mut a, "b.png");
    frame(&mut a);
    assert_eq!(a.preview.source_override, None);
}

#[test]
fn a_picture_or_pdf_written_while_it_is_shown_keeps_its_place() {
    for pdf in [false, true] {
        let mut a = canvas_fixture(pdf, 1.0, (1200, 700), InspectorAt::Right);
        a.inspector_toggle(PaneTool::Scale(Scale::Original));
        (a.preview.scroll, a.preview.hscroll) = (900.0, 40.0);
        frame(&mut a);
        assert_eq!((a.preview.scroll, a.preview.hscroll), (900.0, 40.0));
        rewrite(&mut a, if pdf { "document.pdf" } else { "a.jpg" }, 200);
        a.drain_effects().for_each(drop);
        frame(&mut a);
        let gen = requests(&mut a).pop().unwrap().gen;
        let data = if pdf { PreviewData::Pdf(preview::pdf::Document { pages: vec![Some(preview::pdf::Size { width: 612.0, height: 792.0 }); 4], ..Default::default() }) } else { PreviewData::Image(Bitmap { width: 1439, height: 7435, rgba: vec![] }) };
        a.on_preview(gen, data);
        frame(&mut a);
        assert_eq!((a.preview.scroll, a.preview.hscroll), (900.0, 40.0), "{pdf}");
    }
}

#[test]
fn details_of_a_file_left_behind_are_cancelled() {
    let mut a = app((1200, 700));
    a.set_pane_state(PaneState { visible: true, details: true, ..Default::default() });
    let ask = |a: &mut App, name: &str| {
        select(a, name);
        frame(a);
        requests(a).into_iter().partition::<Vec<_>, _>(|r| r.details)
    };
    let current = |r: &[PreviewRequest]| r.iter().map(|r| r.cancel.is_current(r.gen)).collect::<Vec<_>>();
    let (first, _) = ask(&mut a, "a.rs");
    assert_eq!(current(&first), [true]);
    let (second, preview) = ask(&mut a, "b.png");
    assert_eq!((current(&first), current(&second), current(&preview)), (vec![false], vec![true], vec![true]));
    a.preview_click(PaneHit::CardClose);
    frame(&mut a);
    assert_eq!((current(&second), current(&preview)), (vec![false], vec![true]), "the preview has its own token");
}
