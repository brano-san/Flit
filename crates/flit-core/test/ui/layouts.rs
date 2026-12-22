use super::*;
use crate::input::{Event, MouseButton};
use crate::listing::{attr, DirSnapshot, Listing, Meta};
use crate::location::Location;
use crate::provider::ProviderRequest;
use crate::sort::{self, CaseMode, SortKeys};
use crate::text::tests::Mono;
use crate::text::Gfx;
use crate::render::kind;
use crate::ui::{Bitmap, Effect, IconKind, IconRequest, IconResult, Persisted};
use std::sync::Arc;
use std::time::Duration;

fn loc(s: &str) -> Location {
    Location::parse(s).unwrap()
}

fn app_with(persisted: Persisted) -> App {
    App::new(persisted, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now())
}

fn app_at(path: &str) -> App {
    app_with(Persisted { path: loc(path), ..Default::default() })
}

fn frame(app: &mut App) {
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
}

fn publish(app: &mut App, names: &[String], done: bool) {
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for n in names {
        let dir = !n.contains('.');
        let i = listing.push(n.as_bytes(), Meta { attrs: if dir { attr::DIR } else { 0 }, ..Default::default() });
        keys.push(listing.name(i));
    }
    let view = t.view_spec;
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view, done, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    app.poll();
    frame(app);
}

fn deliver(app: &mut App, names: &[&str]) {
    publish(app, &names.iter().map(|s| s.to_string()).collect::<Vec<_>>(), true);
}

fn files(n: usize, ext: &str) -> Vec<String> {
    (0..n).map(|k| format!("f{k:05}.{ext}")).collect()
}

fn key(app: &mut App, key: Key, mods: Mods) {
    app.on_event(&Event::Key { key, mods, pressed: true }, Instant::now());
    app.on_event(&Event::Key { key, mods: Mods::default(), pressed: false }, Instant::now());
}

const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };
const CTRL_SHIFT: Mods = Mods { ctrl: true, shift: true, alt: false };
const NO: Mods = Mods { ctrl: false, shift: false, alt: false };

fn focused(app: &App) -> Option<String> {
    let v = app.tab().view.as_ref()?;
    Some(String::from_utf8_lossy(v.listing().name(v.focus?)).into_owned())
}

fn selected(app: &App) -> Vec<String> {
    let v = app.tab().view.as_ref().unwrap();
    v.selected().map(|i| String::from_utf8_lossy(v.listing().name(i)).into_owned()).collect()
}

fn center_of(app: &App, row: usize) -> (f32, f32) {
    let r = app.item_parts(app.row_rect(row).unwrap()).body;
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

fn click(app: &mut App, (x, y): (f32, f32)) {
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, Instant::now());
}

#[test]
fn folder_view_rules_apply_to_network_and_picture_listings() {
    let mut network = app_at(r"\\server\share");
    network.settings.opts.view_rules.network = Some(LayoutMode::List);
    deliver(&mut network, &["photo.jpg"]);
    assert_eq!(network.tab().look, LayoutMode::List);
    assert!(network.tab().picture_scan.is_none());

    let mut a = app_at(r"C:\pictures");
    a.settings.opts.view_rules.pictures_min = 50;
    deliver(&mut a, &["one.jpg", "two.txt", "subfolder"]);
    let (tab, ask, snap, cancel) = a
        .drain_effects()
        .find_map(|e| match e {
            Effect::ViewPictures { tab, ask, snap, cancel } => Some((tab, ask, snap, cancel)),
            _ => None,
        })
        .unwrap();
    let share = crate::ui::count_pictures(&snap.listing, &cancel, ask).unwrap();
    a.on_picture_share(tab, ask, share);
    frame(&mut a);
    assert_eq!(a.layout.mode, LayoutMode::Grid);
    a.refresh_view_rules();
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::ViewPictures { .. })));
}

#[test]
fn an_empty_archive_gets_its_rule_but_an_empty_zip_named_folder_does_not() {
    let mut a = app_at(r"C:\work\empty.zip");
    a.settings.opts.view_rules.archive = Some(LayoutMode::Grid);
    deliver(&mut a, &[]);
    assert_eq!(a.tab().look, LayoutMode::Details);
    let t = a.tab();
    let mut archive = t.view.as_ref().unwrap().snap().as_ref().clone();
    archive.listing.archived = true;
    t.slot.publish(Arc::new(archive));
    a.poll();
    frame(&mut a);
    assert_eq!(a.tab().look, LayoutMode::Grid);
}

#[test]
fn a_saved_folder_view_takes_priority_and_disabled_picture_rules_do_not_scan() {
    let mut a = app_at(r"C:\pictures");
    deliver(&mut a, &["one.jpg", "two.png"]);
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::ViewPictures { .. })));
    a.set_view_mode(crate::ui::ViewMode::Folder);
    a.set_layout(LayoutMode::Cards);
    a.settings.opts.view_rules.pictures_min = 50;
    deliver(&mut a, &["one.jpg", "two.png"]);
    assert_eq!(a.layout.mode, LayoutMode::Cards);
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::ViewPictures { .. })));
}

#[test]
fn ctrl_shift_digits_switch_layouts_and_each_folder_remembers_its_own() {
    let mut app = app_at(r"C:\x");
    app.set_view_mode(crate::ui::ViewMode::Folder);
    deliver(&mut app, &["a.txt", "b.txt"]);
    let order = [('2', LayoutMode::Grid), ('5', LayoutMode::List), ('3', LayoutMode::Grid), ('6', LayoutMode::Details)];
    for (digit, mode) in order {
        key(&mut app, Key::Char(digit), CTRL_SHIFT);
        assert_eq!((app.tab().mode, app.tab().look, app.layout.mode), (mode, mode, mode), "Ctrl+Shift+{digit}");
        assert_eq!(app.folder_views().get(folder_key(&loc(r"C:\x"))).unwrap().layout, mode);
    }
    key(&mut app, Key::Char('2'), CTRL_SHIFT);
    assert!(app.layout.header.h == 0.0 && app.layout.flow.per > 1);
    app.run_action("nav.up", Instant::now());
    deliver(&mut app, &["x"]);
    assert_eq!(app.tab().look, LayoutMode::Details, "C:\\ has no view of its own");
    app.go_history(false, Instant::now());
    deliver(&mut app, &["a.txt", "b.txt"]);
    assert_eq!(app.tab().look, LayoutMode::Grid);
}

#[test]
fn the_old_layout_stays_until_the_new_folder_arrives() {
    let mut app = app_at(r"C:\x");
    app.set_view_mode(crate::ui::ViewMode::Folder);
    deliver(&mut app, &["a.txt"]);
    key(&mut app, Key::Char('2'), CTRL_SHIFT);
    app.navigate(loc(r"C:\y"), Instant::now());
    frame(&mut app);
    assert_eq!((app.tab().mode, app.layout.mode), (LayoutMode::Details, LayoutMode::Grid), "the Grid listing of C:\\x is still on screen");
    deliver(&mut app, &["b.txt"]);
    assert_eq!(app.layout.mode, LayoutMode::Details);
}

#[test]
fn zoom_steps_walk_details_tree_list_and_icons_and_ctrl_num_plus_fits_columns() {
    let mut app = app_at(r"C:\x");
    app.set_view_mode(crate::ui::ViewMode::Folder);
    deliver(&mut app, &["a.txt"]);
    assert_eq!((app.tab().mode, app.tab().zoom, app.layout.row_h), (LayoutMode::Details, 0, 24.0));
    let mut seen = Vec::new();
    for _ in 0..6 {
        app.run_action("view.zoom_in", Instant::now());
        frame(&mut app);
        seen.push((app.tab().mode, app.tab().zoom));
    }
    assert_eq!(seen, [(LayoutMode::Tree, 10), (LayoutMode::List, 20), (LayoutMode::Grid, 30), (LayoutMode::Grid, 35), (LayoutMode::Grid, 40), (LayoutMode::Grid, 45)]);
    assert_eq!(zoom_title(app.tab().zoom), "M Icons");
    let icon = app.layout.icon;
    app.on_event(&Event::Key { key: Key::Other, mods: CTRL, pressed: true }, Instant::now());
    app.on_event(&Event::Wheel { dx: 0.0, dy: 1.0 }, Instant::now());
    frame(&mut app);
    assert!(app.layout.icon > icon, "Ctrl+wheel zooms");
    for _ in 0..20 {
        app.on_event(&Event::Wheel { dx: 0.0, dy: 1.0 }, Instant::now());
    }
    assert_eq!((app.tab().zoom, zoom_title(app.tab().zoom)), (ZOOM_XL, "XL Icons"));
    for _ in 0..30 {
        app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    }
    app.on_event(&Event::Key { key: Key::Other, mods: NO, pressed: false }, Instant::now());
    assert_eq!((app.tab().mode, app.tab().zoom), (LayoutMode::Details, 0));
    key(&mut app, Key::NumPlus, CTRL);
    assert!(app.tab().fit_pending);
    assert_eq!(app.tab().zoom, 0, "Ctrl+Num+ fits columns instead of resizing");
    key(&mut app, Key::Char('2'), CTRL_SHIFT);
    assert_eq!((app.tab().mode, app.tab().zoom), (LayoutMode::Grid, ZOOM_LARGE));
    let v = app.folder_views().get(folder_key(&loc(r"C:\x"))).unwrap();
    assert_eq!((v.layout, v.zoom), (LayoutMode::Grid, ZOOM_LARGE), "the saved view keeps the zoom");
    assert_eq!([step_zoom(0, false), step_zoom(29, true), step_zoom(31, false), step_zoom(100, true)], [0, 30, 30, 100]);
    assert!(tile_width(ZOOM_XL) > tile_width(ZOOM_LARGE) && tile_width(ZOOM_LARGE) > tile_width(ZOOM_ICONS));
}

#[test]
fn grid_tiles_take_clicks_gaps_clear_the_selection_and_arrows_move_by_tile_and_band() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    let names = files(30, "txt");
    publish(&mut app, &names, true);
    key(&mut app, Key::Char('2'), CTRL_SHIFT);
    frame(&mut app);
    let per = app.layout.flow.per;
    assert!(per >= 3, "{per} tiles per band");
    let at = center_of(&app, 1);
    click(&mut app, at);
    assert_eq!(selected(&app), [names[1].clone()]);
    key(&mut app, Key::Right, NO);
    assert_eq!(focused(&app).unwrap(), names[2]);
    key(&mut app, Key::Down, NO);
    assert_eq!(focused(&app).unwrap(), names[2 + per]);
    key(&mut app, Key::Up, NO);
    key(&mut app, Key::Left, NO);
    assert_eq!(focused(&app).unwrap(), names[1]);
    let cell = app.row_rect(2).unwrap();
    assert_eq!(app.hit(cell.x + 1.0, cell.y + 1.0), Hit::ListEmpty);
    click(&mut app, (cell.x + 1.0, cell.y + 1.0));
    assert!(selected(&app).is_empty());
    key(&mut app, Key::End, NO);
    assert_eq!(focused(&app).unwrap(), names[29]);
    assert!(app.tab().scroll > 0.0);
    let last = app.row_rect(29).unwrap();
    assert!(last.bottom() <= app.layout.list.bottom() + 0.5, "the focused tile is revealed");
}

#[test]
fn the_size_line_under_a_tile_name_stays_inside_the_tile_at_every_zoom() {
    let mut app = app_at(r"C:\x");
    publish(&mut app, &files(4, "txt"), true);
    for zoom in [ZOOM_ICONS, ZOOM_LARGE, ZOOM_XL] {
        app.set_zoom(zoom);
        frame(&mut app);
        let p = app.item_parts(app.row_rect(0).unwrap());
        let size_bottom = p.name.bottom() + app.cs(14.0);
        assert!(size_bottom <= p.body.bottom() - app.cs(2.0), "zoom {zoom}: size line ends at {size_bottom}, tile at {}", p.body.bottom());
    }
}

#[test]
fn marquee_in_grid_selects_the_tiles_the_band_touches() {
    let mut app = app_at(r"C:\x");
    let names = files(12, "txt");
    publish(&mut app, &names, true);
    key(&mut app, Key::Char('2'), CTRL_SHIFT);
    frame(&mut app);
    let per = app.layout.flow.per;
    let a = app.row_rect(1).unwrap();
    let b = app.item_parts(app.row_rect(per + 2).unwrap()).body;
    let start = (a.x + a.w / 2.0, a.y + 1.0);
    assert_eq!(app.hit(start.0, start.1), Hit::ListEmpty);
    app.on_event(&Event::MouseDown { x: start.0, y: start.1, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseMove { x: b.x + 4.0, y: b.y + 4.0 }, Instant::now());
    assert_eq!(selected(&app), [1, 2, per + 1, per + 2].map(|k| names[k].clone()));
    app.on_event(&Event::MouseUp { x: b.x + 4.0, y: b.y + 4.0, button: MouseButton::Left }, Instant::now());
}

#[test]
fn list_flows_down_columns_and_scrolls_sideways() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    let names = files(300, "txt");
    publish(&mut app, &names, true);
    key(&mut app, Key::Char('5'), CTRL_SHIFT);
    frame(&mut app);
    let l = &app.layout;
    let per = l.flow.per;
    assert!(l.flow.across && l.track.y >= l.list.bottom() && l.thumb.w > 0.0);
    assert_eq!(per, (l.list.h / l.row_h).floor() as usize);
    let at = center_of(&app, 0);
    click(&mut app, at);
    key(&mut app, Key::Right, NO);
    assert_eq!(focused(&app).unwrap(), names[per]);
    key(&mut app, Key::Down, NO);
    assert_eq!(focused(&app).unwrap(), names[per + 1]);
    key(&mut app, Key::End, NO);
    assert!(app.tab().scroll > 0.0);
    let r = app.row_rect(299).unwrap();
    assert!(r.right() <= app.layout.list.right() + 0.5 && r.x >= app.layout.list.x);
    key(&mut app, Key::Home, NO);
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    assert_eq!(app.tab().scroll_target, app.layout.flow.cell.0);
}

#[test]
fn columns_layout_arrows_go_to_the_parent_and_into_folders() {
    let mut app = app_at(r"C:\x\sub");
    deliver(&mut app, &["inner", "z.txt"]);
    app.run_action("view.layout.columns", Instant::now());
    app.drain_effects().for_each(drop);
    key(&mut app, Key::Down, NO);
    assert_eq!(focused(&app).unwrap(), "inner");
    key(&mut app, Key::Right, NO);
    assert_eq!(app.current_location(), &loc(r"C:\x\sub\inner"));
    deliver(&mut app, &["deep.txt"]);
    assert_eq!(app.layout.mode, LayoutMode::Columns, "the parent's view is inherited");
    key(&mut app, Key::Left, NO);
    assert_eq!(app.current_location(), &loc(r"C:\x\sub"));
    let listed = app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::List { path, .. }, .. } if path == *loc(r"C:\x\sub").path()));
    assert!(listed);
    deliver(&mut app, &["inner", "z.txt"]);
    assert_eq!(focused(&app).unwrap(), "inner", "going up selects the folder we came from");
}

fn serve_pane(app: &mut App, effects: &[Effect], path: &str, names: &[&str]) -> bool {
    let Some((gen, out, view)) = effects.iter().find_map(|e| match e {
        Effect::Provider { req: ProviderRequest::List { tab: 0, gen, path: p, view, out, .. }, .. } if *p == *loc(path).path() => Some((*gen, out.clone(), *view)),
        _ => None,
    }) else {
        return false;
    };
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for n in names {
        let i = listing.push(n.as_bytes(), Meta { attrs: if n.contains('.') { 0 } else { attr::DIR }, ..Default::default() });
        keys.push(listing.name(i));
    }
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    out.publish(Arc::new(DirSnapshot { gen, path: loc(path).path().clone(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO }));
    app.poll();
    frame(app);
    true
}

#[test]
fn columns_show_parent_panes_that_reuse_the_old_listing_and_navigate_on_click() {
    let mut app = app_at(r"C:\x\sub");
    deliver(&mut app, &["inner", "z.txt"]);
    app.run_action("view.layout.columns", Instant::now());
    let effects: Vec<Effect> = app.drain_effects().collect();
    assert_eq!(app.layout.panes.len(), 3, "every parent has a pane, the ones that do not fit wait to the left");
    assert!(serve_pane(&mut app, &effects, r"C:\x", &["other", "sub"]));
    assert!(app.layout.list.x > app.layout.panes[2].right() - 1.0);
    let other = app.layout.panes[2];
    assert_eq!(app.hit(other.x + 40.0, other.y + app.layout.row_h * 0.5), Hit::Pane(2, Some(0)));
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Right, NO);
    let effects: Vec<Effect> = app.drain_effects().collect();
    deliver(&mut app, &["deep.txt"]);
    assert!(!serve_pane(&mut app, &effects, r"C:\x\sub", &[]), "the listing of C:\\x\\sub moves into a pane");
    let t = app.tab();
    assert_eq!(t.panes.iter().rev().take(2).map(|p| p.loc.clone()).collect::<Vec<_>>(), [loc(r"C:\x\sub"), loc(r"C:\x")]);
    assert!(t.panes.iter().rev().take(2).all(|p| p.view.is_some()));
    let pane = app.layout.panes[app.layout.panes.len() - 2];
    let y = pane.y + app.layout.row_h * 0.5;
    click(&mut app, (pane.x + 40.0, y));
    assert_eq!(app.current_location(), &loc(r"C:\x\other"));
}

#[test]
fn adaptive_shows_media_folders_as_a_grid_and_keeps_its_first_choice_while_loading() {
    let mut app = app_at(r"C:\pics");
    let media = files(40, "jpg");
    publish(&mut app, &media[..10], false);
    app.run_action("view.layout.adaptive", Instant::now());
    assert_eq!((app.tab().mode, app.tab().look), (LayoutMode::Adaptive, LayoutMode::Grid));
    let mut mixed = media.clone();
    mixed.extend(files(200, "txt"));
    publish(&mut app, &mixed, true);
    assert_eq!(app.tab().look, LayoutMode::Details, "the completed listing determines the final layout");
    app.refresh(Instant::now());
    publish(&mut app, &mixed[..10], false);
    assert_eq!(app.tab().look, LayoutMode::Details, "the next visit starts from the final decision");
}

#[test]
fn adaptive_follows_the_desktop_ini_folder_type() {
    let mut persisted = Persisted { path: loc(r"C:\docs"), ..Default::default() };
    persisted.prefs.defaults.layout = LayoutMode::Adaptive;
    let mut app = app_with(persisted);
    let t = app.tab();
    assert!(t.slot.wants_kind(t.gen));
    t.slot.set_kind(t.gen, FolderKind::Pictures);
    deliver(&mut app, &["a.txt", "b.txt"]);
    assert_eq!(app.tab().look, LayoutMode::Grid);
}

#[test]
fn adaptive_turns_off_the_shared_view_instead_of_refusing() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &["a.txt"]);
    app.run_action("view.same_for_all", Instant::now());
    assert!(app.prefs.same_for_all);
    app.run_action("view.layout.list", Instant::now());
    assert!(app.prefs.same_for_all, "other layouts keep the shared view");
    assert_eq!(app.tab().status_text(), None);
    app.run_action("view.layout.adaptive", Instant::now());
    assert_eq!(app.tab().mode, LayoutMode::Adaptive);
    assert!(!app.prefs.same_for_all, "Adaptive needs its own view per folder");
    assert_eq!(app.tab().status_text(), Some(S::LayoutsAdaptiveShared.t()), "and says what it changed");
    app.run_action("view.layout.details", Instant::now());
    app.run_action("view.layout.adaptive", Instant::now());
    assert!(!app.prefs.same_for_all);
}

#[test]
fn sizes_fall_back_per_layout_when_out_of_range() {
    assert_eq!(Sizes([9, 0, 4, 2, 11]).sanitized(), Sizes([1, 0, 1, 2, 11]));
    assert!(is_media(b"JPG") && is_media(b"mkv") && !is_media(b"pdf") && has_thumbnail(b"pdf") && !has_thumbnail(b"txt"));
}

fn thumbs_asked(app: &mut App) -> Vec<IconRequest> {
    app.drain_effects().filter_map(|e| if let Effect::Thumbnail(r) = e { Some(r) } else { None }).collect()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

#[test]
#[ignore]
fn bench_layouts_on_100k() {
    let mut app = app_at(r"C:\big");
    let mut gfx = Gfx::new(Mono, 1024);
    publish(&mut app, &files(100_000, "jpg"), true);
    app.frame(&mut gfx, Instant::now());
    for (digit, mode) in [('2', LayoutMode::List), ('3', LayoutMode::Cards), ('4', LayoutMode::Columns), ('5', LayoutMode::Grid), ('6', LayoutMode::Adaptive), ('1', LayoutMode::Details)] {
        let t = Instant::now();
        key(&mut app, Key::Char(digit), CTRL_SHIFT);
        app.frame(&mut gfx, Instant::now());
        eprintln!("BENCH switch to {:<9} on 100k entries, key to finished frame {:>7.3} ms", mode.title(), ms(t.elapsed()));
        let _ = app.drain_effects().count();
    }
    key(&mut app, Key::Char('2'), CTRL_SHIFT);
    let fake = Bitmap { width: 128, height: 96, rgba: vec![200; 128 * 96 * 4] };
    let mut times = Vec::new();
    for _ in 0..600 {
        for r in thumbs_asked(&mut app) {
            app.on_thumb(&mut gfx, r.key, IconResult::Ready(fake.clone()));
        }
        gfx.thumbs.uploads.clear();
        app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
        let t = Instant::now();
        app.frame(&mut gfx, Instant::now());
        times.push(t.elapsed());
    }
    times.sort();
    let at = |q: f64| ms(times[((times.len() - 1) as f64 * q) as usize]);
    eprintln!(
        "BENCH Grid scroll over 100k thumbnails, frame CPU  median {:.3} ms  p99 {:.3} ms  max {:.3} ms  ({} thumbnails in the atlas, {} quads, {} on screen, scrolled to {})",
        at(0.5),
        at(0.99),
        at(1.0),
        gfx.thumbs.len(),
        gfx.dl.instances.len(),
        thumb_quads(&gfx),
        app.tab().scroll
    );
}

fn thumb_quads(gfx: &Gfx<Mono>) -> usize {
    gfx.dl.instances.iter().filter(|q| q.kind == kind::THUMB).count()
}

#[test]
fn small_icons_never_ask_for_thumbnails() {
    for (digit, mode) in [('6', LayoutMode::Details), ('5', LayoutMode::List)] {
        let mut app = app_at(r"C:\pics");
        let mut gfx = Gfx::new(Mono, 1024);
        deliver(&mut app, &["a.jpg", "b.png"]);
        key(&mut app, Key::Char(digit), CTRL_SHIFT);
        app.frame(&mut gfx, Instant::now());
        app.frame(&mut gfx, Instant::now() + Duration::from_secs(2));
        assert_eq!(app.layout.mode, mode);
        assert!(app.layout.icon < 32.0, "{mode:?}: {}", app.layout.icon);
        assert!(thumbs_asked(&mut app).is_empty(), "{mode:?}: icons under 32 px keep the type icon and decode nothing");
        assert_eq!(thumb_quads(&gfx), 0, "{mode:?}");
    }
}

#[test]
fn views_with_icons_of_32_px_and_more_ask_for_each_thumbnail_once_and_draw_it_in_place_of_the_icon() {
    for (digit, mode) in [('6', LayoutMode::Details), ('5', LayoutMode::List), ('2', LayoutMode::Grid)] {
        let mut app = app_at(r"C:\pics");
        let mut gfx = Gfx::new(Mono, 1024);
        deliver(&mut app, &["a.jpg", "b.txt", "c"]);
        key(&mut app, Key::Char(digit), CTRL_SHIFT);
        let look = app.tab().look;
        let top = look.levels() - 1;
        app.change_view(|t| t.sizes.0[look.slot()] = top);
        app.frame(&mut gfx, Instant::now());
        assert_eq!(app.layout.mode, mode);
        assert!(app.layout.icon >= 32.0, "{mode:?}: {}", app.layout.icon);
        let asked = thumbs_asked(&mut app);
        assert!(!asked.is_empty(), "{mode:?}");
        assert!(asked.iter().all(|r| r.kind == IconKind::Thumbnail && r.path == *loc(r"C:\pics\a.jpg").path()), "{mode:?}: only the picture is asked for, not the text file or the file without an extension");
        for r in &asked {
            app.on_thumb(&mut gfx, r.key, IconResult::Ready(Bitmap { width: 40, height: 30, rgba: vec![255; 4800] }));
        }
        app.frame(&mut gfx, Instant::now() + Duration::from_secs(2));
        app.frame(&mut gfx, Instant::now() + Duration::from_secs(2));
        assert!(thumbs_asked(&mut app).is_empty(), "{mode:?}: asked once");
        assert_eq!(thumb_quads(&gfx), 1, "{mode:?}");
        app.run_action("view.thumbnails", Instant::now());
        app.frame(&mut gfx, Instant::now());
        assert_eq!(thumb_quads(&gfx), 0, "{mode:?}: the toggle turns thumbnails off");
    }
}

#[test]
fn a_keyboard_jump_scrolls_smoothly_and_a_long_one_snaps_close_first() {
    let mut app = app_at(r"C:\x");
    publish(&mut app, &files(3000, "txt"), true);
    let len = app.view_len();
    key(&mut app, Key::End, Mods::default());
    let (scroll, target) = (app.tab().scroll, app.tab().scroll_target);
    assert!(target > 10.0 * len && scroll < target && target - scroll <= len, "a long jump lands near the end at once: {scroll} {target}");
    let t = Instant::now();
    app.frame(&mut Gfx::new(Mono, 1024), t + Duration::from_millis(16));
    let mid = app.tab().scroll;
    assert!(mid > scroll && mid < target, "and eases the rest: {mid}");
    for k in 2..40 {
        app.frame(&mut Gfx::new(Mono, 1024), t + Duration::from_millis(16 * k));
    }
    assert_eq!(app.tab().scroll, target);
    key(&mut app, Key::PageUp, Mods::default());
    assert!(app.tab().scroll > app.tab().scroll_target, "a short jump eases all the way");
    app.animations = false;
    key(&mut app, Key::Home, Mods::default());
    assert_eq!((app.tab().scroll, app.tab().scroll_target), (0.0, 0.0), "without Animations it jumps");
}

#[test]
fn a_single_wheel_notch_after_idle_glides_instead_of_jumping() {
    let names = files(400, "txt");
    let mut app = app_at(r"C:\x");
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    deliver(&mut app, &refs);
    let mut g = Gfx::new(Mono, 1024);
    let t0 = Instant::now();
    app.frame(&mut g, t0);
    let idle = t0 + Duration::from_secs(5);
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, idle);
    let notch = app.tab().scroll_target;
    assert!(notch > 0.0);
    assert!(app.frame(&mut g, idle + Duration::from_millis(1)), "the glide asks for frames");
    let first = app.tab().scroll;
    assert!(first > 0.0 && first < notch * 0.5, "the first frame after a long idle moves a little, not most of the way: {first} of {notch}");
    let mut t = idle;
    for _ in 0..60 {
        t += Duration::from_millis(16);
        app.frame(&mut g, t);
    }
    assert_eq!(app.tab().scroll, notch);
    assert!(!app.frame(&mut g, t + Duration::from_millis(16)), "no frames once it settles");
    app.smooth_scroll = false;
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, t);
    app.frame(&mut g, t + Duration::from_secs(1));
    assert_eq!(app.tab().scroll, 2.0 * notch, "without smooth scrolling a notch lands at once");
}

#[test]
fn details_rows_keep_a_gutter_where_a_rubber_band_can_start() {
    let names = files(5, "txt");
    let mut app = app_at(r"C:\x");
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    deliver(&mut app, &refs);
    let l = &app.layout;
    assert_eq!(l.mode, LayoutMode::Details);
    assert_eq!(l.gutter, 11.0);
    assert_eq!(l.list.x, l.header.x + l.gutter);
    assert_eq!(l.cols[0].x, l.list.x);
    assert!(l.track.x >= l.list.right() + l.gutter);
    let (x, y) = (l.header.x + 4.0, l.list.y + l.row_h / 2.0);
    assert_eq!(app.hit(x, y), Hit::ListEmpty, "the gutter beside a row is empty space");
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
    let (x2, y2) = (app.layout.cols[0].x + 60.0, app.layout.list.y + 2.5 * app.layout.row_h);
    app.on_event(&Event::MouseMove { x: x2, y: y2 }, Instant::now());
    app.on_event(&Event::MouseUp { x: x2, y: y2, button: MouseButton::Left }, Instant::now());
    assert_eq!(app.tab().view.as_ref().unwrap().selected().count(), 3, "a band started in the gutter selects the rows it crosses");
}

#[test]
fn a_band_through_empty_grid_space_selects_nothing_and_leaves_the_focus_alone() {
    let mut app = app_at(r"C:\x");
    let names = files(3, "jpg");
    publish(&mut app, &names, true);
    key(&mut app, Key::Char('2'), CTRL_SHIFT);
    frame(&mut app);
    let focus = app.tab().view.as_ref().unwrap().focus;
    let last = app.row_rect(names.len() - 1).unwrap();
    let below = last.bottom() + 30.0;
    let x0 = app.layout.list.x + 8.0;
    assert!(below < app.layout.list.bottom() && app.layout.flow.per > names.len());
    app.on_event(&Event::MouseDown { x: x0, y: below, button: MouseButton::Left, clicks: 1 }, Instant::now());
    for k in 1..40 {
        let x = x0 + 12.0 * k as f32;
        app.on_event(&Event::MouseMove { x, y: below + 6.0 }, Instant::now());
        assert_eq!(app.tab().view.as_ref().unwrap().focus, focus, "the focus outline does not chase the pointer at {x}");
    }
    assert!(selected(&app).is_empty());
    app.on_event(&Event::MouseUp { x: x0, y: below, button: MouseButton::Left }, Instant::now());
    let a = app.row_rect(0).unwrap();
    let body = app.item_parts(a).body;
    let gap = a.right();
    app.on_event(&Event::MouseDown { x: gap, y: below, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseMove { x: gap, y: a.y + 1.0 }, Instant::now());
    assert!(selected(&app).is_empty(), "a band in the padding beside the tiles touches none");
    app.on_event(&Event::MouseMove { x: body.x + 10.0, y: body.y + 10.0 }, Instant::now());
    assert!(!selected(&app).is_empty(), "touching a tile selects it");
    app.on_event(&Event::MouseUp { x: body.x + 10.0, y: body.y + 10.0, button: MouseButton::Left }, Instant::now());
}

#[test]
#[ignore]
fn bench_selection_source_on_100k() {
    let mut app = app_at(r"C:\big");
    let mut gfx = Gfx::new(Mono, 1024);
    publish(&mut app, &files(100_000, "jpg"), true);
    app.frame(&mut gfx, Instant::now());
    for n in [1usize, 1_000, 100_000] {
        let v = app.tab_mut().view.as_mut().unwrap();
        v.select_rows(0, n - 1);
        let mut times = Vec::new();
        for _ in 0..9 {
            let t = Instant::now();
            let source = app.selection_source();
            times.push(t.elapsed());
            assert_eq!(source(), app.selection_paths());
        }
        times.sort();
        eprintln!("BENCH selection_source {n:>6} selected, UI thread  median {:.3} ms", ms(times[4]));
    }
}

#[test]
fn columns_parent_panes_get_tooltips_like_the_list() {
    let wide = format!("a-{}", "wide-".repeat(40));
    let mut app = app_at(r"C:\x\sub");
    deliver(&mut app, &["inner", "z.txt"]);
    app.run_action("view.layout.columns", Instant::now());
    let effects: Vec<Effect> = app.drain_effects().collect();
    assert!(serve_pane(&mut app, &effects, r"C:\x", &[wide.as_str(), "sub"]));
    let delay = crate::ui::tooltip::DELAY;
    let tip_over = |app: &mut App, row: usize, at: Instant| {
        let r = app.pane_tip_anchor(app.layout.panes.len() - 1, row).unwrap();
        app.on_event(&Event::MouseMove { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }, at);
        app.on_event(&Event::Timer, at + delay);
        app.tooltip()
    };
    let t0 = Instant::now();
    let tip = tip_over(&mut app, 1, t0).expect("a parent pane row gets a tip");
    assert_eq!(tip.line, "Type: File folder");
    let tip = tip_over(&mut app, 0, t0 + 2 * delay).expect("the cut-off name gets a tip");
    assert!(app.details.pane_elided.contains(&(app.layout.panes.len() - 1, 0)));
    assert_eq!(tip.line, wide);
}

#[test]
fn columns_scroll_sideways_to_parent_panes_that_do_not_fit() {
    let mut app = App::new(Persisted { path: loc(r"C:\a\b\c\d\e"), ..Default::default() }, Vec::new(), 0, false, 1.0, (900, 600), Instant::now());
    app.animations = false;
    deliver(&mut app, &["f", "z.txt"]);
    app.run_action("view.layout.columns", Instant::now());
    app.drain_effects().for_each(drop);
    frame(&mut app);
    let (area, over) = (app.layout.pane_area, app.layout.panes_over);
    assert_eq!(app.layout.panes.len(), 4, "every parent gets a pane");
    assert!(area.w > 0.0 && over > 0.0, "{area:?} {over}");
    assert_eq!(app.layout.panes[3].right(), area.right(), "the nearest parents show first");
    assert!(app.layout.panes[0].right() <= area.x, "the farthest parent waits to the left");
    let first = app.layout.panes[0];
    assert_ne!(app.hit(area.x + 5.0, area.y + 5.0), Hit::Pane(0, None), "a hidden pane takes no clicks");
    let list = app.layout.list;
    app.on_event(&Event::MouseMove { x: list.x + 20.0, y: list.y + 5.0 }, Instant::now());
    app.mods.shift = true;
    app.on_event(&Event::Wheel { dx: 0.0, dy: 1.0 }, Instant::now());
    app.mods.shift = false;
    frame(&mut app);
    assert!(app.tab().panes_back > 0.0);
    assert!(app.layout.panes[0].x > first.x, "Shift+wheel up brings the farther parents in");
    assert_eq!(app.layout.list, list, "the folder itself stays in place");
    for _ in 0..20 {
        app.on_event(&Event::Wheel { dx: -1.0, dy: 0.0 }, Instant::now());
    }
    frame(&mut app);
    assert_eq!((app.tab().panes_back, app.layout.panes[0].x), (over, area.x), "a sideways wheel reaches the farthest parent and stops there");
    let pane = app.layout.panes[1];
    app.on_event(&Event::MouseMove { x: pane.x + 20.0, y: pane.y + 5.0 }, Instant::now());
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    assert_eq!(app.tab().panes_back, over, "a plain wheel over a pane scrolls it up and down only");
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Right, NO);
    deliver(&mut app, &["g.txt"]);
    assert_eq!(app.tab().panes_back, 0.0, "opening a folder shows the nearest parents again");
}

#[test]
fn columns_that_fit_do_not_scroll_sideways() {
    let mut app = App::new(Persisted { path: loc(r"C:\a\b"), ..Default::default() }, Vec::new(), 0, false, 1.0, (1600, 600), Instant::now());
    deliver(&mut app, &["c", "z.txt"]);
    app.run_action("view.layout.columns", Instant::now());
    app.drain_effects().for_each(drop);
    frame(&mut app);
    assert_eq!(app.layout.panes_over, 0.0);
    assert_eq!(app.layout.pane_area.w, app.layout.panes.iter().map(|r| r.w).sum::<f32>(), "all parents fit");
    let (list, panes) = (app.layout.list, app.layout.panes.clone());
    app.on_event(&Event::MouseMove { x: list.x + 20.0, y: list.y + 5.0 }, Instant::now());
    app.mods.shift = true;
    app.on_event(&Event::Wheel { dx: 0.0, dy: 1.0 }, Instant::now());
    frame(&mut app);
    assert_eq!((app.tab().panes_back, &app.layout.panes), (0.0, &panes));
}

#[test]
fn a_finger_scrolls_a_columns_pane_slides_the_panes_sideways_and_a_tap_still_opens() {
    let mut app = app_at(r"C:\x\sub");
    deliver(&mut app, &["inner", "z.txt"]);
    app.run_action("view.layout.columns", Instant::now());
    let effects: Vec<Effect> = app.drain_effects().collect();
    let mut names: Vec<String> = (0..200).map(|k| format!("zz{k:03}")).collect();
    names.push("sub".into());
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert!(serve_pane(&mut app, &effects, r"C:\x", &names));
    assert!(app.layout.panes_over > 0.0, "some panes wait to the left");
    let k = app.layout.panes.len() - 1;
    let pane = app.layout.panes[k];
    let scroll = |a: &App| a.pane_scroll(k);
    assert_eq!(scroll(&app), 0.0);
    let (x, y) = (pane.x + 40.0, pane.bottom() - 40.0);
    let t = Instant::now() + Duration::from_secs(1);
    let end = app.touch_swipe((x, y), (x, y - 150.0), t);
    assert!((scroll(&app) - 150.0).abs() <= 1.0, "the pane follows the finger: {}", scroll(&app));
    assert_eq!(app.current_location(), &loc(r"C:\x\sub"), "a drag opens nothing");
    app.touch_flick(end, scroll);
    let back = app.tab().panes_back;
    let t = end + Duration::from_secs(10);
    let pane = app.layout.panes[k];
    app.touch_swipe((pane.x + 40.0, pane.y + 60.0), (pane.x + 40.0 + app.layout.panes_over, pane.y + 60.0), t);
    assert_eq!(app.tab().panes_back, (back + app.layout.panes_over).min(app.layout.panes_over), "a sideways drag reveals the panes on the left");
    let p0 = app.layout.panes[0];
    app.touch_swipe((p0.x + 40.0, p0.y + 60.0), (p0.x + 40.0 - app.layout.panes_over, p0.y + 60.0), t + Duration::from_secs(5));
    assert_eq!(app.tab().panes_back, 0.0, "and back");
    let pane = app.layout.panes[k];
    let row_y = pane.y + app.layout.row_h * 0.5;
    assert!(matches!(app.hit(pane.x + 40.0, row_y), Hit::Pane(_, Some(_))));
    app.touch_tap((pane.x + 40.0, row_y), t + Duration::from_secs(10));
    assert_ne!(app.current_location(), &loc(r"C:\x\sub"), "a tap opens the folder like a click");
}

#[test]
fn a_finger_drag_scrolls_the_tree_like_the_list() {
    let mut app = app_at(r"C:\x");
    publish(&mut app, &(0..200).map(|k| format!("d{k:03}")).collect::<Vec<_>>(), true);
    app.run_action("view.layout.tree", Instant::now());
    frame(&mut app);
    assert_eq!(app.layout.mode, LayoutMode::Tree);
    let (x, y) = (app.layout.list.x + 60.0, app.layout.list.y + 300.0);
    let end = app.touch_swipe((x, y), (x, y - 200.0), Instant::now() + Duration::from_secs(1));
    assert!((app.tab().scroll - 200.0).abs() <= 1.0, "the tree follows the finger: {}", app.tab().scroll);
    assert!(app.tab().view.as_ref().unwrap().selected().next().is_none(), "panning selects nothing");
    assert!(app.marquee.is_none());
    app.touch_flick(end, |a| a.tab().scroll);
}

#[test]
fn everything_the_inspector_shows_as_a_picture_video_or_book_gets_a_thumbnail() {
    for ext in crate::preview::IMAGES.iter().copied().chain(["dng", "orf", "cr3", "svg", "asf", "vob", "divx", "epub", "cbz", "fb2"]) {
        assert!(has_thumbnail(ext.as_bytes()), "{ext}");
    }
    assert!(!has_thumbnail(b"pdb") && !has_thumbnail(b"ts"), "debug symbols and TypeScript are not books or videos");
}

#[test]
fn a_folder_of_typescript_is_details_and_one_of_camera_video_is_a_grid() {
    for (ext, expected) in [("ts", LayoutMode::Details), ("m2ts", LayoutMode::Grid)] {
        let names: Vec<String> = (0..10).map(|k| format!("f{k}.{ext}")).collect();
        let app = crate::ui::harness::app(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(adaptive_layout(FolderKind::Unknown, app.tab().view.as_ref().unwrap()), expected, "{ext}");
    }
}
