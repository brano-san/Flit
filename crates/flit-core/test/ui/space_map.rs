use super::super::harness::{app, frame, press};
use super::*;
use crate::input::Event;
use crate::text::tests::Mono;
use crate::text::Gfx;
use crate::ui::{Drive, Places};
use std::sync::Arc;

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

fn request(app: &mut App) -> (u64, FsPath, OpCtl, bool) {
    let found = app.drain_effects().filter_map(|e| if let Effect::SpaceMap { id, path, ctl, draft } = e { Some((id, path, ctl, draft)) } else { None }).next_back();
    found.unwrap()
}

fn with_kinds(kinds: &[&str]) -> Batch {
    let mut b = Batch::default();
    b.kinds.extend(kinds.iter().map(|k| (*k).to_owned()));
    b
}

fn sample() -> Batch {
    let mut b = with_kinds(&["mkv", "txt"]);
    b.push(0, b"media", DIR, 0, 0);
    b.push(0, b"notes.txt", 4, 90_000, 98_304);
    b.push(1, b"films", DIR, 0, 0);
    b.push(3, b"long.mkv", 3, 600_000, 614_400);
    b.push(3, b"short.mkv", 3, 300_000, 307_200);
    b.push(3, b"about.txt", 4, 50_000, 53_248);
    b
}

fn opened(batch: Batch) -> (App, u64) {
    let mut app = app(&["file.txt"]);
    app.run_action("folder.space_map", Instant::now());
    let (id, path, ..) = request(&mut app);
    assert_eq!(path, p(r"C:\Work"));
    app.on_space_batch(id, batch, Instant::now());
    app.on_space_done(id, Ok(()));
    frame(&mut app);
    (app, id)
}

fn map(app: &App) -> &Map {
    app.map().unwrap()
}

fn centre(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

fn spot(app: &App, wanted: Spot) -> (f32, f32) {
    let v = &map(app).view;
    let control = v.controls.iter().find(|(_, s)| *s == wanted).map(|(r, _)| *r);
    let row = || v.shown.iter().find(|(_, s, _)| *s == wanted).map(|(r, ..)| *r);
    let tile = || v.tiles.iter().find(|t| if t.rest.is_some() { wanted == Spot::Rest(t.id) } else { wanted == Spot::Tile(t.id) }).map(|t| t.r);
    centre(control.or_else(row).or_else(tile).unwrap_or_else(|| panic!("{wanted:?} is not on the page")))
}

fn click_at(app: &mut App, (x, y): (f32, f32), button: MouseButton, clicks: u8, mods: Mods) {
    let now = Instant::now();
    app.on_event(&Event::MouseMove { x, y }, now);
    app.mods = mods;
    app.on_event(&Event::MouseDown { button, x, y, clicks }, now);
    app.on_event(&Event::MouseUp { button, x, y }, now);
    app.mods = Mods::default();
    frame(app);
}

fn click(app: &mut App, wanted: Spot) {
    click_at(app, spot(app, wanted), MouseButton::Left, 1, Mods::default());
}

fn name(app: &App, id: u32) -> String {
    String::from_utf8(map(app).report.name(id).to_vec()).unwrap()
}

fn deletion(app: &mut App) -> Vec<FsPath> {
    app.drain_effects()
        .find_map(|e| match e {
            Effect::Provider { req: ProviderRequest::Op { op: FileOp::Trash(items), .. }, .. } => Some(items),
            _ => None,
        })
        .unwrap()
}

#[test]
fn the_map_opens_in_its_own_tab_and_its_files_return_in_place() {
    let mut app = app(&["file.txt"]);
    app.run_action("folder.space_map", Instant::now());
    let (id, _, ctl, draft) = request(&mut app);
    assert!(draft && app.on_map());
    assert_eq!(app.tabs.items.len(), 2);
    assert!(app.tab().title().contains("Work") && app.tab().title() != "Work");
    app.on_space_batch(id, sample(), Instant::now());
    app.on_space_done(id, Ok(()));
    frame(&mut app);
    click(&mut app, Spot::Close);
    assert!(!app.on_map() && ctl.is_cancelled());
    assert_eq!(app.tabs.items.len(), 2);
    assert_eq!(app.tab().title(), "Work");
}

#[test]
fn tiles_and_rows_appear_while_the_folder_is_still_being_counted() {
    let mut app = app(&["file.txt"]);
    app.run_action("folder.space_map", Instant::now());
    let (id, ..) = request(&mut app);
    frame(&mut app);
    assert!(map(&app).view.tiles.is_empty());
    let start = Instant::now();
    let mut first = with_kinds(&["bin"]);
    first.push(0, b"one.bin", 3, 10, 4096);
    app.on_space_batch(id, first, start);
    frame(&mut app);
    assert_eq!((map(&app).view.tiles.len(), map(&app).view.shown.len()), (1, 1));
    let mut second = Batch::default();
    second.push(0, b"two.bin", 3, 10, 8192);
    app.on_space_batch(id, second, start + Duration::from_millis(10));
    frame(&mut app);
    assert_eq!(map(&app).view.tiles.len(), 1, "the picture is not rebuilt for every portion");
    app.on_space_batch(id, Batch::default(), start + LIVE_LAYOUT);
    frame(&mut app);
    assert_eq!((map(&app).view.tiles.len(), map(&app).view.shown.len()), (2, 2));
    assert!(map(&app).scanning());
    assert_eq!(name(&app, map(&app).view.tiles[0].id), "two.bin");
}

#[test]
fn a_choice_made_during_the_count_survives_later_portions() {
    let mut app = app(&["file.txt"]);
    app.run_action("folder.space_map", Instant::now());
    let (id, ..) = request(&mut app);
    let now = Instant::now();
    app.on_space_batch(id, sample(), now);
    frame(&mut app);
    click(&mut app, Spot::Row(2));
    let mut more = Batch::default();
    more.push(0, b"huge.mkv", 3, 9_000_000, 9_000_000);
    app.on_space_batch(id, more, now + Duration::from_secs(1));
    frame(&mut app);
    assert_eq!((map(&app).view.focus, map(&app).picked()), (2, vec![2]));
    assert!(matches!(map(&app).view.shown[0].1, Spot::Row(7)));
}

#[test]
fn a_draft_from_the_index_is_replaced_by_the_count_and_keeps_the_selection() {
    let mut app = app(&["file.txt"]);
    app.run_action("folder.space_map", Instant::now());
    let (id, ..) = request(&mut app);
    let mut draft = with_kinds(&["txt"]);
    draft.push(0, b"notes.txt", 3, 80_000, 81_920);
    draft.push(0, b"gone.txt", 3, 500, 4096);
    app.on_search_event(crate::ui::SearchEvent::Sizes { id, batch: draft }, Instant::now());
    frame(&mut app);
    assert!(map(&app).draft && map(&app).note(false).contains(S::SpaceMapDraft.t()));
    click(&mut app, Spot::Row(1));
    app.on_space_batch(id, sample(), Instant::now());
    frame(&mut app);
    assert_eq!(map(&app).report.len(), 3, "the draft stays on screen until the count is complete");
    app.on_space_done(id, Ok(()));
    frame(&mut app);
    let m = map(&app);
    assert!(!m.draft && m.fresh.is_none());
    assert_eq!((m.report.len(), m.view.focus), (7, 2));
    assert_eq!(name(&app, 2), "notes.txt");
}

#[test]
fn refresh_counts_again_behind_the_old_picture() {
    let (mut app, old) = opened(sample());
    click(&mut app, Spot::Row(1));
    app.run_action("nav.refresh", Instant::now());
    let (id, _, ctl, draft) = request(&mut app);
    assert!(id != old && !draft);
    let mut b = Batch::default();
    b.push(0, b"media", DIR, 0, 0);
    b.push(1, b"new.bin", NO_EXTENSION, 5, 5);
    app.on_space_batch(old, sample(), Instant::now());
    app.on_space_batch(id, b, Instant::now());
    frame(&mut app);
    assert_eq!(map(&app).report.len(), 7);
    click(&mut app, Spot::Scan);
    assert!(ctl.is_cancelled());
    assert_eq!((map(&app).report.len(), &map(&app).state), (7, &State::Stopped));
    click(&mut app, Spot::Scan);
    let (id, ..) = request(&mut app);
    let mut b = Batch::default();
    b.push(0, b"media", DIR, 0, 0);
    app.on_space_batch(id, b, Instant::now());
    app.on_space_done(id, Ok(()));
    assert_eq!((map(&app).report.len(), map(&app).view.focus), (2, 1));
}

#[test]
fn nested_folders_draw_inside_their_parents_and_chains_share_one_header() {
    let (app, _) = opened(sample());
    let v = &map(&app).view;
    let folder = v.tiles.iter().find(|t| t.id == 1).unwrap();
    assert_eq!(folder.end, 3, "media holds only films");
    assert_eq!(map(&app).report.label(1, 3), "media/films/");
    for id in [4, 5, 6] {
        let tile = v.tiles.iter().find(|t| t.id == id).unwrap();
        assert!(tile.depth > folder.depth);
        assert!(tile.r.x >= folder.r.x && tile.r.right() <= folder.r.right() && tile.r.y > folder.r.y && tile.r.bottom() <= folder.r.bottom());
    }
    for (k, a) in v.tiles.iter().enumerate() {
        assert!(a.r.x >= v.canvas.x - 0.5 && a.r.right() <= v.canvas.right() + 0.5 && a.r.bottom() <= v.canvas.bottom() + 0.5);
        for b in &v.tiles[k + 1..] {
            let apart = a.r.right() <= b.r.x + 0.01 || b.r.right() <= a.r.x + 0.01 || a.r.bottom() <= b.r.y + 0.01 || b.r.bottom() <= a.r.y + 0.01;
            assert!(apart || map(&app).report.within(b.id, a.id) || map(&app).report.within(a.id, b.id), "tiles {} and {} overlap", a.id, b.id);
        }
    }
}

#[test]
fn double_click_wheel_and_crumbs_move_through_the_folders() {
    let (mut app, _) = opened(sample());
    let tile = spot(&app, Spot::Tile(4));
    let at = spot(&app, Spot::Row(1));
    click_at(&mut app, at, MouseButton::Left, 2, Mods::default());
    assert_eq!(map(&app).view.root, 3);
    click(&mut app, Spot::Crumb(0));
    assert_eq!(map(&app).view.root, 0);
    app.on_event(&Event::MouseMove { x: tile.0, y: tile.1 }, Instant::now());
    app.on_event(&Event::Wheel { dx: 0.0, dy: 1.0 }, Instant::now());
    frame(&mut app);
    assert_eq!(map(&app).view.root, 3);
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    frame(&mut app);
    assert_eq!(map(&app).view.root, 1);
    press(&mut app, Key::Backspace, false);
    assert_eq!((map(&app).view.root, map(&app).view.focus), (0, 1));
}

#[test]
fn space_on_disk_and_file_size_change_places() {
    let mut b = Batch::default();
    b.push(0, b"sparse", NO_EXTENSION, 1_000_000, 0);
    b.push(0, b"plain", NO_EXTENSION, 5_000, 8_192);
    let (mut app, _) = opened(b);
    assert_eq!(map(&app).view.shown[0].1, Spot::Row(2));
    assert!(map(&app).note(false).contains("8.0 KB") || map(&app).note(false).contains("8 KB"), "{}", map(&app).note(false));
    click(&mut app, Spot::Metric);
    assert_eq!(map(&app).view.shown[0].1, Spot::Row(1));
    assert_eq!(map(&app).metric_label(), S::SpaceMapLogical.t());
}

#[test]
fn a_type_leads_to_its_largest_files() {
    let (mut app, _) = opened(sample());
    click(&mut app, Spot::Side(Side::Kinds));
    let kinds: Vec<Spot> = map(&app).view.shown.iter().map(|(_, s, _)| *s).collect();
    assert_eq!(kinds, [Spot::Kind(3), Spot::Kind(4)]);
    click(&mut app, Spot::Kind(4));
    assert_eq!(map(&app).view.only, Some(4));
    let at = spot(&app, Spot::Kind(4));
    click_at(&mut app, at, MouseButton::Left, 2, Mods::default());
    let files: Vec<Spot> = map(&app).view.shown.iter().map(|(_, s, _)| *s).collect();
    assert_eq!((map(&app).view.side, files), (Side::Files, vec![Spot::File(2), Spot::File(6)]));
    click(&mut app, Spot::Side(Side::Files));
    assert_eq!(map(&app).view.shown.len(), 4);
}

#[test]
fn several_items_are_deleted_in_one_operation_and_the_map_stays() {
    let (mut app, id) = opened(sample());
    click(&mut app, Spot::Side(Side::Files));
    click(&mut app, Spot::File(4));
    let at = spot(&app, Spot::File(2));
    click_at(&mut app, at, MouseButton::Left, 1, Mods { ctrl: true, ..Mods::default() });
    assert_eq!(map(&app).picked(), [2, 4]);
    assert_eq!(map(&app).picked_total(), Totals { bytes: 690_000, disk: 712_704, files: 2 });
    click(&mut app, Spot::Delete);
    if app.dialogs.form.is_some() || app.dialogs.confirm.is_some() {
        press(&mut app, Key::Enter, false);
    }
    let mut paths = deletion(&mut app);
    paths.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    assert_eq!(paths, [p(r"C:\Work\media\films\long.mkv"), p(r"C:\Work\notes.txt")]);
    assert!(app.on_map());
    app.on_space_gone(id, &[2, 4]);
    frame(&mut app);
    let m = map(&app);
    assert_eq!(m.report.totals(0), Totals { bytes: 350_000, disk: 360_448, files: 2 });
    assert!(m.picked().is_empty() && m.view.focus == 0);
}

#[test]
fn a_finished_deletion_asks_the_disk_which_items_are_gone() {
    let (mut app, id) = opened(sample());
    let report = |items: Vec<FsPath>| OpReport::new(FileOp::Trash(items.clone()), items.into_iter().map(|path| (path.clone(), path)).collect());
    app.recheck_maps(&report(vec![p(r"C:\Work\media\films"), p(r"C:\Other\x")]));
    let asked: Vec<_> = app.drain_effects().filter_map(|e| if let Effect::SpaceCheck { id, paths } = e { Some((id, paths)) } else { None }).collect();
    assert_eq!(asked, [(id, vec![(3, p(r"C:\Work\media\films"))])]);
}

#[test]
fn the_context_menu_offers_the_actions_for_the_item_under_the_pointer() {
    let (mut app, _) = opened(sample());
    let at = spot(&app, Spot::Tile(2));
    click_at(&mut app, at, MouseButton::Right, 1, Mods::default());
    assert_eq!(map(&app).picked(), [2]);
    let commands: Vec<PlaceCmd> = app.menu.iter().filter_map(|c| if let crate::ui::menu::Cmd::Place(c) = c { Some(c.clone()) } else { None }).collect();
    for wanted in [MapCmd::Show(2), MapCmd::Open(2), MapCmd::Copy, MapCmd::Delete] {
        assert!(commands.contains(&PlaceCmd::Map(wanted)), "{wanted:?} {commands:?}");
    }
    app.menu.clear();
    app.on_event(&Event::Key { key: Key::Char('C'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true }, Instant::now());
    assert!(app.drain_effects().any(|e| matches!(e, Effect::SetClipboardFiles { paths, cut: false } if paths == [p(r"C:\Work\notes.txt")])));
}

#[test]
fn showing_a_file_opens_its_folder_and_back_returns_to_the_map() {
    let (mut app, _) = opened(sample());
    app.map_command(MapCmd::Show(4), Instant::now());
    let shown = app.tab().location().to_windows().unwrap();
    assert_eq!(shown, p(r"C:\Work\media\films"));
    assert!(!app.on_map());
    if app.tabs.items.len() == 2 {
        app.run_action("nav.back", Instant::now());
        assert!(app.on_map());
        assert_eq!(map(&app).report.len(), 7);
    }
}

#[test]
fn keys_walk_the_tree_without_leaving_it() {
    let (mut app, _) = opened(sample());
    press(&mut app, Key::Down, false);
    assert_eq!(map(&app).view.focus, 1);
    press(&mut app, Key::Right, false);
    assert_eq!(map(&app).view.opened, 1);
    press(&mut app, Key::Down, false);
    press(&mut app, Key::Right, false);
    press(&mut app, Key::Right, false);
    assert_eq!(map(&app).view.focus, 4);
    press(&mut app, Key::Right, false);
    assert_eq!((map(&app).view.focus, map(&app).view.side), (4, Side::Tree));
    press(&mut app, Key::Left, false);
    assert_eq!(map(&app).view.focus, 3);
    app.on_event(&Event::Char('n'), Instant::now());
    frame(&mut app);
    assert!(app.on_map() && map(&app).view.focus == 3);
}

#[test]
fn the_pointer_shows_the_full_path_size_and_count() {
    let (mut app, _) = opened(sample());
    let (x, y) = spot(&app, Spot::Tile(4));
    app.on_event(&Event::MouseMove { x, y }, Instant::now());
    let tip = app.map_tip(Spot::Tile(4)).unwrap();
    let text = format!("{} {}", tip.line, tip.details.join("|"));
    assert!(text.contains(r"C:\Work\media\films\long.mkv") && text.contains("600"), "{text}");
    let folder = app.map_tip(Spot::Tile(1)).unwrap();
    assert!(format!("{} {:?}", folder.line, folder.details).contains('3'));
}

#[test]
fn drives_and_selected_folders_offer_the_map() {
    let mut app = app(&["file.txt"]);
    app.set_places(Arc::new(Places { drives: vec![Drive { path: p(r"C:\"), label: "Local Disk (C:)".into(), total: 1_000_000, free: 400_000, file_system: String::new(), removable: false, unmounted: false, kind: None, remote: None }], ..Default::default() }));
    app.place_command(PlaceCmd::SpaceMap(p(r"C:\")), Instant::now());
    let (id, path, ..) = request(&mut app);
    assert_eq!(path, p(r"C:\"));
    let mut b = Batch::default();
    b.push(0, b"half", NO_EXTENSION, 300_000, 300_000);
    app.on_space_batch(id, b, Instant::now());
    frame(&mut app);
    assert!(map(&app).note(false).contains("50%"), "{}", map(&app).note(false));
    app.on_space_done(id, Ok(()));
    assert_eq!(map(&app).hidden, 300_000);
}

#[test]
fn errors_and_empty_folders_are_named() {
    let (app, _) = opened(Batch::default());
    assert!(map(&app).note(false).contains(S::SpaceMapEmpty.t()));
    let mut failed = harness_failed();
    frame(&mut failed);
    assert_eq!(map(&failed).note(false), "denied");
}

fn harness_failed() -> App {
    let mut app = app(&["file.txt"]);
    app.run_action("folder.space_map", Instant::now());
    let (id, ..) = request(&mut app);
    app.on_space_done(id, Err("denied".into()));
    app
}

#[test]
fn every_part_of_the_page_is_named_and_drawn_at_every_size() {
    let (mut app, _) = opened(sample());
    let tree = app.accessibility();
    let names: Vec<&str> = tree.nodes.iter().map(|n| n.name.as_str()).collect();
    for wanted in [S::SpaceMapClose.t(), S::SpaceMapRescan.t(), S::SpaceMapTree.t(), S::SpaceMapTypes.t()] {
        assert!(names.contains(&wanted), "{wanted} in {names:?}");
    }
    assert!(names.iter().any(|n| n.contains("notes.txt")));
    for (w, h) in [(300, 200), (640, 480), (1920, 1080)] {
        app.on_event(&Event::Resized { width: w, height: h }, Instant::now());
        for side in Side::ALL {
            app.map_mut().unwrap().turn(side);
            app.map_layout();
            app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
        }
    }
}

#[test]
fn the_delete_key_moves_the_chosen_tile_to_the_bin() {
    let (mut app, _) = opened(sample());
    click(&mut app, Spot::Tile(4));
    app.on_event(&Event::Key { key: Key::Delete, mods: Mods::default(), pressed: true }, Instant::now());
    if app.dialogs.form.is_some() {
        press(&mut app, Key::Enter, false);
    }
    assert_eq!(deletion(&mut app), [p(r"C:\Work\media\films\long.mkv")]);
}
