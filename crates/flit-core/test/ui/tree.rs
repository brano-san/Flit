use super::*;
use crate::input::{Event, Key, Mods, MouseButton};
use crate::listing::{attr, DirSnapshot, Listing, Meta};
use crate::location::Location;
use crate::sort::{self, CaseMode, SortKeys, ViewSpec};
use crate::text::tests::Mono;
use crate::text::Gfx;
use crate::ui::layouts::ZOOM_TREE;
use crate::path::FsPath;
use crate::provider::FileOp;
use crate::ui::Persisted;
use std::time::{Duration, Instant};

fn app() -> App {
    App::new(Persisted { path: Location::parse(r"C:\Work").unwrap(), ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now())
}

fn frame(app: &mut App) {
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
}

fn meta(dir: bool) -> Meta {
    Meta { attrs: if dir { attr::DIR } else { 0 }, size: 10, ..Default::default() }
}

fn snapshot(gen: u64, path: &Location, view: ViewSpec, top: &[&str], nested: &[(&str, &str)]) -> DirSnapshot {
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for n in top {
        let i = listing.push(n.as_bytes(), meta(!n.contains('.')));
        keys.push(listing.name(i));
    }
    for (folder, n) in nested {
        let i = listing.push_nested(n.as_bytes(), meta(!n.contains('.')), 0, folder.as_bytes());
        keys.push(listing.name(i));
    }
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    DirSnapshot { gen, path: path.path().clone(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO }
}

fn deliver(app: &mut App, top: &[&str], nested: &[(&str, &str)]) {
    let t = app.tab();
    let snap = snapshot(t.gen, t.location(), t.view_spec, top, nested);
    t.slot.publish(Arc::new(snap));
    app.poll();
    frame(app);
}

fn resort(app: &mut App) {
    loop {
        let job = app.drain_effects().filter_map(|e| if let Effect::Resort { tab, gen, view, snap } = e { Some((tab, gen, view, snap)) } else { None }).next_back();
        let Some((tab, gen, view, snap)) = job else { break };
        let mut order = Vec::new();
        sort::sort(&snap.listing, &snap.keys, view, &mut order);
        app.on_resorted(tab, gen, view, snap.listing.len(), order);
    }
    frame(app);
}

fn rows(app: &App) -> Vec<String> {
    let v = app.tab().view.as_ref().unwrap();
    v.rows().iter().map(|&i| String::from_utf8_lossy(v.listing().name(i)).into_owned()).collect()
}

fn focus(app: &mut App, name: &str) {
    let v = app.tab_mut().view.as_mut().unwrap();
    let i = (0..v.listing().len() as u32).find(|&i| v.listing().name(i) == name.as_bytes()).unwrap();
    v.clear_selection();
    v.set_selected(i, true);
    v.focus = Some(i);
}

fn key(app: &mut App, key: Key, shift: bool) {
    app.on_event(&Event::Key { key, mods: Mods { shift, ..Mods::default() }, pressed: true }, Instant::now());
    frame(app);
}

fn answer_probes(app: &mut App, children: &[(&str, &[&str])]) {
    let view = app.tab().view_spec;
    for p in &app.tab().tree.probes {
        let rel = String::from_utf8_lossy(&p.rel).into_owned();
        let names = children.iter().find(|c| c.0 == rel).map_or(&[][..], |c| c.1);
        let snap = snapshot(p.gen, &Location::parse(r"C:\Work").unwrap(), ViewSpec { tree: false, deep: false, ..view }, names, &[]);
        p.slot.publish(Arc::new(snap));
    }
    app.poll();
    frame(app);
}

fn tree_app() -> App {
    let mut app = app();
    deliver(&mut app, &["alpha", "beta", "z.txt"], &[]);
    assert!(app.run_action("view.layout.tree", Instant::now()));
    resort(&mut app);
    assert_eq!(app.tab().mode, LayoutMode::Tree);
    assert_eq!(app.tab().zoom, ZOOM_TREE);
    app
}

#[test]
fn closing_a_selection_resolves_nested_parents_once_and_keeps_equal_leaf_names_separate() {
    let mut app = tree_app();
    for path in ["alpha", "beta", "alpha\\same", "beta\\same"] {
        app.tab_mut().open_branch(path.as_bytes().to_vec());
    }
    deliver(&mut app, &["alpha", "beta"], &[("alpha", "same"), ("beta", "same"), ("alpha\\same", "a.txt"), ("alpha\\same", "b.txt"), ("beta\\same", "c.txt")]);
    app.shape_view();
    let v = app.tab_mut().view.as_mut().unwrap();
    v.clear_selection();
    for i in [3, 4, 5, 6] {
        v.set_selected(i, true);
    }
    assert_eq!(app.tree_targets(false), [3]);
    assert_eq!(app.tree_targets(true), [2, 3]);
}

#[test]
fn opening_a_folder_in_the_tree_lists_it_and_shows_its_children_under_it() {
    let mut app = tree_app();
    app.drain_effects().for_each(drop);
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    let listed = app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::List { ref path, view, .. }, .. } if path.as_bytes().ends_with(b"alpha") && !view.deep));
    assert!(listed, "the folder is listed on its own");
    answer_probes(&mut app, &[("alpha", &["inner", "a.txt"])]);
    assert_eq!(rows(&app), ["alpha", "inner", "a.txt", "beta", "z.txt"]);
    let v = app.tab().view.as_ref().unwrap();
    assert_eq!(v.depth(v.rows()[1]), 1);
    key(&mut app, Key::Left, false);
    assert_eq!(rows(&app), ["alpha", "beta", "z.txt"], "Left closes the open folder");
    key(&mut app, Key::Right, false);
    assert_eq!(rows(&app), ["alpha", "inner", "a.txt", "beta", "z.txt"], "children load once");
    focus(&mut app, "a.txt");
    key(&mut app, Key::Left, false);
    assert_eq!(rows(&app), ["alpha", "inner", "a.txt", "beta", "z.txt"], "Left on a child keeps its parent open");
    assert_eq!(focused(&app), "alpha", "and moves to the parent");
    key(&mut app, Key::Left, false);
    assert_eq!(rows(&app), ["alpha", "beta", "z.txt"], "a second Left closes the parent");
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    focus(&mut app, "a.txt");
    key(&mut app, Key::Left, true);
    assert_eq!(rows(&app), ["alpha", "beta", "z.txt"], "Shift+Left on a child closes the parent with everything inside");
    assert_eq!(focused(&app), "alpha");
}

fn focused(app: &App) -> String {
    let v = app.tab().view.as_ref().unwrap();
    v.focus.map(|i| String::from_utf8_lossy(v.listing().name(i)).into_owned()).unwrap_or_default()
}

#[test]
fn numpad_plus_minus_and_star_expand_collapse_and_expand_all_without_typing() {
    let mut app = tree_app();
    focus(&mut app, "alpha");
    key(&mut app, Key::NumPlus, false);
    app.on_event(&Event::Char('+'), Instant::now());
    answer_probes(&mut app, &[("alpha", &["inner", "a.txt"])]);
    assert_eq!(rows(&app), ["alpha", "inner", "a.txt", "beta", "z.txt"]);
    assert!(app.tab().filter.is_none(), "the typed plus does not start a filter");
    key(&mut app, Key::NumMinus, false);
    app.on_event(&Event::Char('-'), Instant::now());
    assert_eq!(rows(&app), ["alpha", "beta", "z.txt"]);
    key(&mut app, Key::NumStar, false);
    app.on_event(&Event::Char('*'), Instant::now());
    answer_probes(&mut app, &[("alpha\\inner", &["deep.txt"])]);
    assert_eq!(rows(&app), ["alpha", "inner", "deep.txt", "a.txt", "beta", "z.txt"]);
    assert!(app.tab().filter.is_none());
    app.on_event(&Event::Char('-'), Instant::now());
    assert_eq!(app.tab().filter.as_ref().map(|f| f.text().to_owned()).as_deref(), Some("-"), "only the character of the numpad key is swallowed, once");
}

#[test]
fn open_all_expands_every_level_and_close_all_folds_them() {
    let mut app = tree_app();
    focus(&mut app, "alpha");
    assert!(app.run_action("tree.open_all", Instant::now()));
    answer_probes(&mut app, &[("alpha", &["inner"])]);
    answer_probes(&mut app, &[("alpha\\inner", &["deep.txt"])]);
    assert_eq!(rows(&app), ["alpha", "inner", "deep.txt", "beta", "z.txt"]);
    focus(&mut app, "alpha");
    assert!(app.run_action("tree.close_all", Instant::now()));
    assert_eq!(rows(&app), ["alpha", "beta", "z.txt"]);
    assert!(app.tab().open_paths().is_empty());
}

#[test]
fn clicking_the_chevron_toggles_the_folder() {
    let mut app = tree_app();
    let cr = app.chevron_rect(0).expect("folders have a chevron");
    let (x, y) = (cr.x + cr.w / 2.0, cr.y + cr.h / 2.0);
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, Instant::now());
    answer_probes(&mut app, &[("alpha", &["b.txt"])]);
    assert_eq!(rows(&app), ["alpha", "b.txt", "beta", "z.txt"]);
    assert!(app.chevron_rect(1).is_none(), "files have no chevron");
}

#[test]
fn subfolders_mode_lists_nested_items_and_marks_the_tab() {
    let mut app = app();
    deliver(&mut app, &["alpha", "z.txt"], &[]);
    app.drain_effects().for_each(drop);
    assert!(app.run_action("subfolders.toggle", Instant::now()));
    let deep = app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::List { view, .. }, .. } if view.deep));
    assert!(deep, "the folder is listed with its subfolders");
    assert!(app.tab().title().ends_with(" [...]"));
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "a.txt"), ("alpha", "sub"), ("alpha\\sub", "s.txt")]);
    let mut shown = rows(&app);
    shown.sort();
    assert_eq!(shown, ["a.txt", "alpha", "s.txt", "sub", "z.txt"]);
    let c = app.tab().view.as_ref().unwrap().all_counts();
    assert_eq!((c.dirs, c.files), (2, 3));
    assert!(app.run_action("subfolders.toggle", Instant::now()));
    resort(&mut app);
    assert_eq!(rows(&app), ["alpha", "z.txt"], "nested items hide without a reload");
    let c = app.tab().view.as_ref().unwrap().all_counts();
    assert_eq!((c.dirs, c.files), (1, 1), "hidden nested items are not counted");
    assert!(!app.tab().title().ends_with(" [...]"));
}

fn listed_deep(app: &mut App) -> Option<bool> {
    app.drain_effects().find_map(|e| match e {
        Effect::Provider { req: ProviderRequest::List { view, .. }, .. } => Some(view.deep),
        _ => None,
    })
}

#[test]
fn a_drive_root_never_opens_with_subfolders_but_can_still_switch_them_on() {
    let mut app = app();
    let (root, work) = (Location::parse(r"C:\").unwrap(), Location::parse(r"C:\Work").unwrap());
    app.navigate(root.clone(), Instant::now());
    deliver(&mut app, &["Work"], &[]);
    app.drain_effects().for_each(drop);
    assert!(app.run_action("subfolders.toggle", Instant::now()));
    assert_eq!(listed_deep(&mut app), Some(true), "switching subfolders on at the root still works");
    app.navigate(work, Instant::now());
    assert_eq!(listed_deep(&mut app), Some(true), "other folders keep the remembered view");
    deliver(&mut app, &["a.txt"], &[]);
    app.navigate(root.clone(), Instant::now());
    assert_eq!(listed_deep(&mut app), Some(false), "arriving at a root lists only its own items");
    assert!(!app.tab().subfolders);
    let mut saved = Persisted { path: root, ..Default::default() };
    saved.prefs.defaults.subfolders = true;
    let mut restored = App::new(saved, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now());
    assert_eq!(listed_deep(&mut restored), Some(false), "a root restored at startup never walks its whole tree");
}

#[test]
fn folders_and_files_can_be_hidden_separately() {
    let mut app = app();
    deliver(&mut app, &["alpha", "beta", "z.txt"], &[]);
    assert!(app.run_action("view.toggle_folders", Instant::now()));
    resort(&mut app);
    assert_eq!(rows(&app), ["z.txt"]);
    assert!(app.run_action("view.toggle_files", Instant::now()));
    resort(&mut app);
    assert!(rows(&app).is_empty());
    assert!(app.run_action("view.toggle_folders", Instant::now()));
    resort(&mut app);
    assert_eq!(rows(&app), ["alpha", "beta"]);
    let shown = app.tab().view.as_ref().unwrap().shown_counts();
    assert_eq!((shown.dirs, shown.files), (2, 0));
}

fn lowest_text(app: &mut App, now: Instant) -> f32 {
    let mut g = Gfx::new(Mono, 1024);
    app.frame(&mut g, now);
    let list = app.layout.list;
    g.dl.instances.iter().filter(|i| i.kind == crate::render::kind::GLYPH && list.contains(i.rect[0], i.rect[1])).map(|i| i.rect[1]).fold(0.0, f32::max)
}

#[test]
fn tree_folders_fold_their_rows_in_and_out_and_the_rows_below_follow() {
    let mut app = tree_app();
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    answer_probes(&mut app, &[("alpha", &["inner", "a.txt"])]);
    let fold = app.tab().motion.fold.expect("the new rows fold in");
    assert_eq!((fold.line, fold.lines), (1, 2));
    let t = fold.since;
    let (start, mid, end) = (lowest_text(&mut app, t), lowest_text(&mut app, t + Duration::from_millis(50)), lowest_text(&mut app, t + Duration::from_millis(400)));
    assert!(start < mid && mid < end, "rows below slide down: {start} {mid} {end}");
    assert!(app.tab().motion.fold.is_none());
    key(&mut app, Key::Left, false);
    let fold = app.tab().motion.fold.expect("the rows fold out");
    assert_eq!(fold.lines, -2);
    let t = fold.since;
    let (start, mid, end) = (lowest_text(&mut app, t), lowest_text(&mut app, t + Duration::from_millis(50)), lowest_text(&mut app, t + Duration::from_millis(400)));
    assert!(start > mid && mid > end, "rows below slide up into the gap: {start} {mid} {end}");
    app.animations = false;
    key(&mut app, Key::Right, false);
    assert_eq!(rows(&app), ["alpha", "inner", "a.txt", "beta", "z.txt"]);
    assert!(app.tab().motion.fold.is_none(), "without Animations the rows are there at once");
}

#[test]
fn recursive_open_upgrades_pending_lists_and_waits_for_each_final_reply() {
    let mut app = tree_app();
    app.run_action("select.all", Instant::now());
    app.tree_open(false);
    app.tree_open(true);
    let t = app.tab();
    assert_eq!(t.tree.probes.len(), 2);
    for p in &t.tree.probes {
        assert!(p.all);
        let mut reply = snapshot(p.gen, t.location(), t.view_spec, &["same", "x.txt"], &[]);
        reply.done = p.rel == b"alpha";
        p.slot.publish(Arc::new(reply));
    }
    app.poll();
    assert_eq!(rows(&app), ["alpha", "same", "x.txt", "beta", "z.txt"]);
    let t = app.tab();
    assert_eq!(t.tree.probes.len(), 2);
    for p in &t.tree.probes {
        let names = match p.rel.as_slice() {
            b"beta" => &["same", "y.txt"][..],
            br"alpha\same" => &["a.txt"][..],
            _ => panic!("unexpected probe"),
        };
        p.slot.publish(Arc::new(snapshot(p.gen, t.location(), t.view_spec, names, &[])));
    }
    app.poll();
    assert_eq!(rows(&app), ["alpha", "same", "a.txt", "x.txt", "beta", "same", "y.txt", "z.txt"]);
    assert_eq!(app.tab().tree.probes.len(), 1);
    app.tree_open(true);
    assert_eq!(app.tab().tree.probes.len(), 1);
    answer_probes(&mut app, &[(r"beta\same", &["b.txt"])]);
    assert!(app.tab().tree.probes.is_empty());
    assert_eq!(rows(&app), ["alpha", "same", "a.txt", "x.txt", "beta", "same", "b.txt", "y.txt", "z.txt"]);
    assert_eq!(app.tab().view.as_ref().unwrap().selected_count(), 3);
}

#[test]
fn tree_keeps_open_paths_across_layout_and_refresh_and_rebuilds_child_order() {
    let mut app = tree_app();
    let initial = [("alpha", "a.txt"), ("beta", "b.txt")];
    deliver(&mut app, &["alpha", "beta"], &initial);
    focus(&mut app, "alpha");
    app.tree_open(false);
    assert_eq!(rows(&app), ["alpha", "a.txt", "beta"]);
    let address = app.tab().open_paths().get(b"alpha".as_slice()).unwrap().as_ptr();
    app.set_layout(LayoutMode::Details);
    resort(&mut app);
    assert_eq!(app.tab().view.as_ref().unwrap().tree_open(), None);
    app.set_layout(LayoutMode::Tree);
    resort(&mut app);
    assert_eq!(rows(&app), ["alpha", "a.txt", "beta"]);
    assert_eq!(app.tab().open_paths().get(b"alpha".as_slice()).unwrap().as_ptr(), address);
    deliver(&mut app, &["alpha", "beta"], &[("beta", "a.txt"), ("alpha", "b.txt")]);
    assert_eq!(rows(&app), ["alpha", "b.txt", "beta"]);
    assert!(app.run_action("nav.refresh", Instant::now()));
    deliver(&mut app, &["alpha", "beta"], &initial);
    assert_eq!(rows(&app), ["alpha", "a.txt", "beta"]);
    assert_eq!(app.tab().open_paths().get(b"alpha".as_slice()).unwrap().as_ptr(), address);
    assert!(app.run_action("nav.up", Instant::now()));
    deliver(&mut app, &["alpha", "beta"], &initial);
    assert_eq!(rows(&app), ["alpha", "beta"]);
    assert!(app.tab().open_paths().is_empty());
}

#[test]
fn recursive_close_does_not_hash_every_prefix_of_an_unrelated_branch() {
    for selected in [2, 10] {
        let mut app = tree_app();
        let names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
        deliver(&mut app, &names[..selected], &[]);
        let tab = app.tab_mut();
        let mut path = b"z".to_vec();
        for _ in 0..256 {
            tab.open_branch(path.clone());
            path.extend_from_slice(br"\z");
        }
        let bytes = tab.open_paths().iter().map(Vec::len).sum::<usize>();
        for name in &names[..selected] {
            tab.open_branch(name.as_bytes().to_vec());
            tab.open_branch(format!(r"{name}\sub").into_bytes());
        }
        tab.open_branch(b"alphabet".to_vec());
        app.shape_view();
        app.run_action("select.all", Instant::now());
        assert_eq!(app.tree_targets(true).len(), selected);
        crate::hash::HASHED_BYTES.set(0);
        app.tree_close(true);
        let hashed = crate::hash::HASHED_BYTES.get();
        assert!(hashed < 8 * bytes, "{selected} targets, {hashed} bytes hashed for {bytes} path bytes");
        assert_eq!(app.tab().open_paths().len(), 257);
        assert!(app.tab().open_paths().contains(b"alphabet".as_slice()));
    }
}

#[test]
fn single_empty_reply_skips_indexing_unrelated_children() {
    let mut app = tree_app();
    let folders: Vec<_> = (0..256).map(|i| format!("dir{i}")).collect();
    let nested: Vec<_> = folders.iter().map(|name| (name.as_str(), "inner")).collect();
    deliver(&mut app, &["alpha"], &nested);
    crate::hash::HASHED_BYTES.set(0);
    app.expand(vec![b"alpha".to_vec()], Expansion::Children);
    assert_eq!(crate::hash::HASHED_BYTES.get(), 0);
    assert!(app.tab().tree.probes.is_empty());
}

#[test]
fn polling_one_leaf_does_not_rehash_all_open_paths() {
    let mut app = tree_app();
    let folders: Vec<_> = (0..256).map(|i| format!("dir{i}")).collect();
    let names: Vec<_> = folders.iter().map(String::as_str).collect();
    deliver(&mut app, &names, &[]);
    app.run_action("select.all", Instant::now());
    app.tree_open(true);
    let t = app.tab();
    assert_eq!(t.tree.probes.len(), 256);
    let p = &t.tree.probes[0];
    p.slot.publish(Arc::new(snapshot(p.gen, t.location(), t.view_spec, &[], &[])));
    let path_bytes = t.open_paths().iter().map(Vec::len).sum::<usize>();
    crate::hash::HASHED_BYTES.set(0);
    assert!(app.poll_tree());
    let hashed = crate::hash::HASHED_BYTES.get();
    assert!(hashed < path_bytes, "{hashed} bytes hashed for {path_bytes} path bytes");
    let t = app.tab();
    assert_eq!(t.tree.probes.len(), 255);
    assert_eq!(t.view.as_ref().unwrap().tree_open().unwrap().len(), 256);
}

#[test]
fn failed_tree_list_can_be_retried_after_reopening() {
    let mut app = tree_app();
    focus(&mut app, "alpha");
    app.tree_open(true);
    assert_eq!(listed_deep(&mut app), Some(false));
    let t = app.tab();
    let probe = &t.tree.probes[0];
    let mut reply = snapshot(probe.gen, t.location(), t.view_spec, &[], &[]);
    reply.error = Some(crate::listing::FsError { kind: crate::listing::FsErrorKind::Unavailable, code: 0 });
    probe.slot.publish(Arc::new(reply));
    app.poll();
    assert_eq!(listed_deep(&mut app), None);
    app.tree_close(false);
    app.tree_open(false);
    assert_eq!(listed_deep(&mut app), Some(false));
    answer_probes(&mut app, &[("alpha", &["ok.txt"])]);
    assert_eq!(rows(&app), ["alpha", "ok.txt", "beta", "z.txt"]);
}

#[test]
fn redundant_tree_actions_keep_cached_counts_and_stop_pending_recursion() {
    let mut app = tree_app();
    deliver(&mut app, &["alpha", "beta"], &[("beta", "b.txt")]);
    focus(&mut app, "alpha");
    app.tree_open(true);
    app.tree_close(false);
    assert!(app.tab().tree.probes[0].all);
    let view = app.tab().view.as_ref().unwrap();
    assert_eq!(view.shown_counts().dirs, 2);
    assert!(app.tree_key(false, Mods { shift: true, ..Default::default() }));
    assert!(!app.tab().tree.probes[0].all);
    assert!(app.tab().view.as_ref().unwrap().shown_counts_cached());
    app.tree_close(false);
    assert!(app.tab().view.as_ref().unwrap().shown_counts_cached());
    app.tree_open(true);
    app.tab().view.as_ref().unwrap().shown_counts();
    app.tree_open(true);
    assert!(app.tab().view.as_ref().unwrap().shown_counts_cached());
    assert!(app.tab().tree.probes[0].all);
}

#[test]
fn recursive_close_stops_pending_descendants_but_keeps_sibling_requests_recursive() {
    let mut app = tree_app();
    focus(&mut app, "alpha");
    app.tree_open(true);
    answer_probes(&mut app, &[("alpha", &["inner"])]);
    focus(&mut app, "beta");
    app.tree_open(true);
    focus(&mut app, "alpha");
    app.tree_close(true);
    answer_probes(&mut app, &[(r"alpha\inner", &["hidden"]), ("beta", &["visible"])]);
    assert_eq!(app.tab().tree.probes.len(), 1);
    assert_eq!(app.tab().tree.probes[0].rel, br"beta\visible");
    assert_eq!(rows(&app), ["alpha", "beta", "visible", "z.txt"]);
    app.tree_open(true);
    assert!(app.tab().tree.probes.iter().any(|p| p.rel == br"alpha\inner\hidden"));
}

#[test]
fn late_recursive_replies_keep_closed_roots_closed_and_ignore_stale_generations() {
    let mut app = tree_app();
    deliver(&mut app, &["alpha", "beta", "c", "d", "e"], &[]);
    app.run_action("select.all", Instant::now());
    app.tree_open(true);
    app.tree_close(true);
    for p in &app.tab().tree.probes {
        p.slot.publish(Arc::new(snapshot(p.gen + 1, app.tab().location(), app.tab().view_spec, &["old"], &[])));
    }
    app.poll();
    assert_eq!(app.tab().tree.probes.len(), 5);
    answer_probes(&mut app, &[("alpha", &["inner"]), ("beta", &["new.txt"])]);
    assert_eq!(rows(&app), ["alpha", "beta", "c", "d", "e"]);
    assert!(app.tab().tree.probes.is_empty());
    app.tree_open(true);
    assert_eq!(app.tab().tree.probes.len(), 1);
    assert_eq!(app.tab().tree.probes[0].rel, br"alpha\inner");
    answer_probes(&mut app, &[(r"alpha\inner", &["last.txt"])]);
    assert_eq!(rows(&app), ["alpha", "inner", "last.txt", "beta", "new.txt", "c", "d", "e"]);
}

#[test]
fn closing_many_roots_compares_full_paths_on_hash_collisions() {
    let (a, b) = ("Report 168_txt", "Report 300_txt");
    assert_eq!(hash(a.as_bytes()), hash(b.as_bytes()));
    let mut app = tree_app();
    deliver(&mut app, &[a, "a", "b", "c", "d"], &[]);
    for path in [a, b] {
        app.tab_mut().open_branch(path.as_bytes().to_vec());
        app.tab_mut().open_branch(format!(r"{path}\sub").into_bytes());
    }
    app.run_action("select.all", Instant::now());
    app.tree_close(true);
    assert_eq!(app.tab().open_paths(), &FxHashSet::from_iter([b.as_bytes().to_vec(), format!(r"{b}\sub").into_bytes()]));
}

#[test]
fn recursive_close_of_multiple_paths_respects_component_boundaries() {
    let mut app = tree_app();
    for path in ["alpha", "alpha\\same", "alphabet", "alphabet\\same", "beta", "beta\\other", "beta\\other\\deep"] {
        app.tab_mut().open_branch(path.as_bytes().to_vec());
    }
    app.run_action("select.all", Instant::now());
    app.tree_close(true);
    assert_eq!(app.tab().open_paths(), &FxHashSet::from_iter([b"alphabet".to_vec(), br"alphabet\same".to_vec()]));
}

#[test]
fn recursive_open_traverses_a_deep_loaded_tree_without_listing_it_again() {
    let mut app = tree_app();
    let mut paths = Vec::new();
    let mut folder = String::from("a");
    for _ in 0..512 {
        paths.push(folder.clone());
        folder.push_str(r"\a");
    }
    let nested: Vec<_> = paths.iter().rev().map(|p| (p.as_str(), "a")).collect();
    let t = app.tab();
    let snap = snapshot(t.gen, t.location(), ViewSpec { deep: true, ..t.view_spec }, &["a"], &nested);
    t.slot.publish(Arc::new(snap));
    app.poll();
    app.run_action("select.all", Instant::now());
    app.tree_open(true);
    assert_eq!(app.shown_rows(), 513);
    app.run_action("select.all", Instant::now());
    app.tree_open(true);
    assert_eq!(app.tab().open_paths().len(), 513);
    assert!(app.tab().tree.probes.is_empty());
    app.tree_close(true);
    assert_eq!(app.shown_rows(), 1);
}

fn partial(app: &mut App, top: &[&str], done: bool) {
    let t = app.tab();
    let mut snap = snapshot(t.gen, t.location(), t.view_spec, top, &[]);
    snap.done = done;
    t.slot.publish(Arc::new(snap));
    app.poll();
    frame(app);
}

fn rescan(app: &mut App) {
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(crate::provider::ProviderEvent::Rescan { tab, gen }, Instant::now());
}

fn changes(app: &mut App, name: &str, kinds: Vec<crate::listing::ChangeKind>) {
    use crate::listing::{DirChange, Label};
    let (tab, gen) = (app.tab().id, app.tab().gen);
    let changes = kinds.into_iter().map(|kind| DirChange { label: Label::Keep, kind, name: name.as_bytes().to_vec(), meta: Some(meta(!name.contains('.'))) }).collect();
    app.on_provider_event(crate::provider::ProviderEvent::Changes { tab, gen, changes }, Instant::now());
    frame(app);
}

fn picked(app: &App) -> Vec<String> {
    let v = app.tab().view.as_ref().unwrap();
    v.selected().map(|i| [v.listing().folder(i), v.listing().name(i)].map(String::from_utf8_lossy).join("/")).collect()
}

fn pick_nested(app: &mut App, folder: &str, name: &str) {
    let v = app.tab_mut().view.as_mut().unwrap();
    let i = (0..v.listing().len() as u32).find(|&i| v.is_visible(i) && v.listing().folder(i) == folder.as_bytes() && v.listing().name(i) == name.as_bytes()).unwrap();
    v.clear_selection();
    v.set_selected(i, true);
    v.focus = Some(i);
}

fn expanded(children: &[&str]) -> App {
    let mut app = tree_app();
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    answer_probes(&mut app, &[("alpha", children)]);
    app
}

fn start(app: &mut App, op: FileOp) -> crate::provider::OpId {
    app.drain_effects().for_each(drop);
    app.start_confirmed(crate::location::ProviderId::Local, op);
    app.drain_effects().find_map(|e| if let Effect::Provider { req: ProviderRequest::Op { id, .. }, .. } = e { Some(id) } else { None }).unwrap()
}

fn finish(app: &mut App, id: crate::provider::OpId, op: FileOp, items: &[(&str, &str)]) {
    let items = items.iter().map(|(a, b)| (FsPath::parse(a).unwrap(), FsPath::parse(b).unwrap())).collect();
    let tab = app.tab().id;
    app.on_provider_event(crate::provider::ProviderEvent::OpDone { tab, id, error: None, report: Some(crate::provider::OpReport::new(op, items)) }, Instant::now());
    frame(app);
}

#[test]
fn a_folder_opened_while_the_listing_streams_keeps_its_children_when_it_ends() {
    let mut app = tree_app();
    rescan(&mut app);
    partial(&mut app, &["alpha", "z.txt"], false);
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    answer_probes(&mut app, &[("alpha", &["child.txt"])]);
    partial(&mut app, &["alpha", "z.txt", "other.txt"], true);
    answer_probes(&mut app, &[("alpha", &["child.txt"])]);
    assert_eq!(rows(&app), ["alpha", "child.txt", "other.txt", "z.txt"]);
    assert_eq!(picked(&app), ["/alpha"]);
}

#[test]
fn a_tree_reloaded_in_the_background_lists_its_open_folders_when_shown() {
    let mut app = expanded(&["child.txt"]);
    app.run_action("tab.new", Instant::now());
    frame(&mut app);
    let (tab, gen) = (app.tabs.items[0].id, app.tabs.items[0].gen);
    app.on_provider_event(crate::provider::ProviderEvent::Rescan { tab, gen }, Instant::now());
    let t = &app.tabs.items[0];
    t.slot.publish(Arc::new(snapshot(t.gen, t.location(), t.view_spec, &["alpha", "beta", "z.txt"], &[])));
    app.poll();
    app.select_tab(0);
    answer_probes(&mut app, &[("alpha", &["child.txt"])]);
    assert_eq!(rows(&app), ["alpha", "child.txt", "beta", "z.txt"]);
}

#[test]
fn a_removed_folder_takes_its_rows_and_a_new_one_with_that_name_starts_closed() {
    use crate::listing::ChangeKind::{Added, Removed};
    let mut app = expanded(&["old.txt"]);
    changes(&mut app, "alpha", vec![Removed]);
    assert_eq!(rows(&app), ["beta", "z.txt"]);
    changes(&mut app, "alpha", vec![Added]);
    assert_eq!(rows(&app), ["alpha", "beta", "z.txt"]);
    pick_nested(&mut app, "", "alpha");
    key(&mut app, Key::Right, false);
    answer_probes(&mut app, &[("alpha", &["new.txt"])]);
    assert_eq!(rows(&app), ["alpha", "new.txt", "beta", "z.txt"]);
}

#[test]
fn a_folder_with_a_longer_name_survives_the_removal_of_its_prefix() {
    let mut app = app();
    deliver(&mut app, &["alpha", "alphabet"], &[]);
    app.run_action("view.layout.tree", Instant::now());
    resort(&mut app);
    app.run_action("select.all", Instant::now());
    app.tree_open(false);
    answer_probes(&mut app, &[("alpha", &["a.txt"]), ("alphabet", &["b.txt"])]);
    changes(&mut app, "alpha", vec![crate::listing::ChangeKind::Removed]);
    assert_eq!(rows(&app), ["alphabet", "b.txt"]);
}

#[test]
fn a_reload_returns_the_selection_to_the_nested_row_and_not_to_its_namesake() {
    let mut app = app();
    deliver(&mut app, &["alpha", "same.txt"], &[]);
    app.run_action("view.layout.tree", Instant::now());
    resort(&mut app);
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    answer_probes(&mut app, &[("alpha", &["same.txt"])]);
    pick_nested(&mut app, "alpha", "same.txt");
    rescan(&mut app);
    deliver(&mut app, &["alpha", "same.txt"], &[]);
    assert_eq!(picked(&app), [""; 0], "the root namesake is not taken for it");
    rescan(&mut app);
    deliver(&mut app, &["alpha", "same.txt"], &[]);
    answer_probes(&mut app, &[("alpha", &["same.txt"])]);
    assert_eq!(picked(&app), ["alpha/same.txt"], "a second reload before the folder arrived keeps it too");
    let v = app.tab().view.as_ref().unwrap();
    assert_eq!(v.focus, v.selected().next());
}

#[test]
fn a_choice_made_while_a_nested_selection_returns_wins() {
    let mut app = expanded(&["child.txt"]);
    pick_nested(&mut app, "alpha", "child.txt");
    rescan(&mut app);
    deliver(&mut app, &["alpha", "beta", "z.txt"], &[]);
    focus(&mut app, "beta");
    answer_probes(&mut app, &[("alpha", &["child.txt"])]);
    assert_eq!(picked(&app), ["/beta"]);
}

#[test]
fn a_selection_survives_a_second_reload_before_the_first_one_ends() {
    let mut app = app();
    deliver(&mut app, &["a.txt", "b.txt", "c.txt"], &[]);
    focus(&mut app, "c.txt");
    rescan(&mut app);
    partial(&mut app, &["a.txt"], false);
    rescan(&mut app);
    deliver(&mut app, &["a.txt", "b.txt", "c.txt"], &[]);
    assert_eq!(picked(&app), ["/c.txt"]);
    app.run_action("nav.up", Instant::now());
    rescan(&mut app);
    deliver(&mut app, &["Work", "Other"], &[]);
    assert_eq!(picked(&app), ["/Work"], "the folder left by Up is still selected");
}

#[test]
fn a_choice_made_while_a_reload_streams_wins_over_the_old_selection() {
    let mut app = app();
    let all = ["a.txt", "b.txt", "c.txt"];
    deliver(&mut app, &all, &[]);
    focus(&mut app, "c.txt");
    rescan(&mut app);
    partial(&mut app, &all[..2], false);
    focus(&mut app, "a.txt");
    partial(&mut app, &all, true);
    assert_eq!(picked(&app), ["/a.txt"]);
    rescan(&mut app);
    focus(&mut app, "b.txt");
    deliver(&mut app, &all, &[]);
    assert_eq!(picked(&app), ["/b.txt"], "also when it was made in the old listing");
}

#[test]
fn rows_with_equal_names_have_their_own_accessible_elements() {
    let mut app = tree_app();
    deliver(&mut app, &["alpha", "beta"], &[]);
    app.run_action("select.all", Instant::now());
    app.tree_open(false);
    answer_probes(&mut app, &[("alpha", &["same.txt"]), ("beta", &["same.txt"])]);
    let ids: Vec<u64> = app.accessibility().nodes.iter().filter(|n| n.name == "same.txt").map(|n| n.id).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    app.on_event(&Event::A11ySelect(ids[1]), Instant::now());
    assert_eq!(picked(&app), ["beta/same.txt"]);
}

#[test]
fn an_accessible_row_that_moved_is_not_taken_for_another() {
    let mut app = app();
    deliver(&mut app, &["a.txt", "b.txt"], &[]);
    let id = app.accessibility().nodes.iter().find(|n| n.name == "a.txt").unwrap().id;
    let t = app.tab();
    t.slot.publish(Arc::new(snapshot(t.gen, t.location(), t.view_spec, &["0.txt", "a.txt", "b.txt"], &[])));
    app.poll();
    app.on_event(&Event::A11ySelect(id), Instant::now());
    assert!(!picked(&app).contains(&"/0.txt".to_owned()));
}

#[test]
fn a_deleted_nested_file_leaves_the_tree_and_its_neighbour_is_selected() {
    let mut app = expanded(&["a.txt", "b.txt", "c.txt"]);
    pick_nested(&mut app, "alpha", "b.txt");
    let op = FileOp::Trash(vec![FsPath::parse(r"C:\Work\alpha\b.txt").unwrap()]);
    let id = start(&mut app, op.clone());
    finish(&mut app, id, op, &[(r"C:\Work\alpha\b.txt", r"C:\Work\alpha\b.txt")]);
    assert_eq!(rows(&app), ["alpha", "a.txt", "c.txt", "beta", "z.txt"]);
    assert_eq!(picked(&app), ["alpha/c.txt"]);
}

#[test]
fn a_deleted_file_in_a_closed_loaded_folder_does_not_return_with_it() {
    let mut app = expanded(&["a.txt", "b.txt"]);
    focus(&mut app, "alpha");
    key(&mut app, Key::Left, false);
    let op = FileOp::Delete(vec![FsPath::parse(r"C:\Work\alpha\b.txt").unwrap()]);
    let id = start(&mut app, op.clone());
    finish(&mut app, id, op, &[(r"C:\Work\alpha\b.txt", r"C:\Work\alpha\b.txt")]);
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    assert_eq!(rows(&app), ["alpha", "a.txt", "beta", "z.txt"]);
}

#[test]
fn a_renamed_nested_file_stays_selected_under_its_new_name_without_a_reload() {
    let mut app = expanded(&["a.txt", "b.txt"]);
    pick_nested(&mut app, "alpha", "a.txt");
    let gen = app.tab().gen;
    let op = FileOp::Rename { item: FsPath::parse(r"C:\Work\alpha\a.txt").unwrap(), name: b"q.txt".to_vec() };
    let id = start(&mut app, op.clone());
    finish(&mut app, id, op, &[(r"C:\Work\alpha\a.txt", r"C:\Work\alpha\q.txt")]);
    assert_eq!(rows(&app), ["alpha", "b.txt", "q.txt", "beta", "z.txt"]);
    assert_eq!(picked(&app), ["alpha/q.txt"]);
    assert_eq!(app.tab().gen, gen);
}

#[test]
fn a_reload_keeps_the_editor_of_a_nested_file_until_its_folder_arrives_without_it() {
    for (children, kept) in [(&["b.txt", "a.txt"][..], true), (&["b.txt"], false)] {
        let mut app = expanded(&["a.txt", "b.txt"]);
        pick_nested(&mut app, "alpha", "a.txt");
        key(&mut app, Key::F(2), false);
        app.on_event(&Event::Char('q'), Instant::now());
        rescan(&mut app);
        deliver(&mut app, &["alpha", "beta", "z.txt"], &[]);
        assert_eq!(app.rename_text(), Some("q.txt"), "the folder is still being read");
        answer_probes(&mut app, &[("alpha", children)]);
        assert_eq!(app.is_renaming(), kept);
        app.drain_effects().for_each(drop);
        key(&mut app, Key::Enter, false);
        let op = app.drain_effects().find_map(|e| if let Effect::Provider { req: ProviderRequest::Op { op, .. }, .. } = e { Some(op) } else { None });
        let item = FsPath::parse(r"C:\Work\alpha\a.txt").unwrap();
        assert_eq!(op, kept.then(|| FileOp::Rename { item, name: b"q.txt".to_vec() }));
    }
}

#[test]
fn files_copied_into_a_loaded_folder_reload_the_tree_once() {
    let mut app = expanded(&["a.txt"]);
    let listed = |app: &mut App| app.drain_effects().filter(|e| matches!(e, Effect::Provider { req: ProviderRequest::List { path, .. }, .. } if path.as_bytes().ends_with(b"Work"))).count();
    let op = FileOp::Copy { items: vec![FsPath::parse(r"C:\Work\z.txt").unwrap()], dest: FsPath::parse(r"C:\Work\alpha").unwrap() };
    let id = start(&mut app, op.clone());
    finish(&mut app, id, op.clone(), &[(r"C:\Work\z.txt", r"C:\Work\alpha\z.txt")]);
    assert_eq!(listed(&mut app), 1);
    deliver(&mut app, &["alpha", "beta", "z.txt"], &[]);
    answer_probes(&mut app, &[("alpha", &["a.txt", "z.txt"])]);
    assert_eq!(rows(&app), ["alpha", "a.txt", "z.txt", "beta", "z.txt"]);
    let gen = app.tab().gen;
    let id = start(&mut app, op.clone());
    finish(&mut app, id, op, &[(r"C:\Work\z.txt", r"C:\Work\beta\z.txt")]);
    assert_eq!(app.tab().gen, gen, "a folder never opened needs nothing");
}

#[test]
fn a_probe_answered_after_a_recursive_listing_adds_no_second_rows() {
    let mut app = tree_app();
    focus(&mut app, "alpha");
    key(&mut app, Key::Right, false);
    let probe = (app.tab().tree.probes[0].gen, app.tab().tree.probes[0].slot.clone());
    app.toggle_subfolders();
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "child.txt")]);
    let place = app.tab().location().clone();
    probe.1.publish(Arc::new(snapshot(probe.0, &place, ViewSpec::default(), &["child.txt"], &[])));
    app.poll();
    frame(&mut app);
    assert_eq!(rows(&app), ["alpha", "child.txt", "z.txt"]);
}

#[test]
fn a_folder_selected_with_its_own_children_is_one_item_for_file_operations() {
    let mut app = expanded(&["a.txt", "b.txt"]);
    app.run_action("select.all", Instant::now());
    let all = [r"C:\Work\alpha", r"C:\Work\beta", r"C:\Work\z.txt"].map(|p| FsPath::parse(p).unwrap());
    assert_eq!(app.selected_items().len(), 5);
    assert_eq!(app.item_roots(&app.selected_items()).unwrap(), all);
    app.drain_effects().for_each(drop);
    app.run_action("file.copy", Instant::now());
    assert!(app.drain_effects().any(|e| matches!(e, Effect::SetClipboardFiles { paths, .. } if paths == all)));
    app.run_action("file.share", Instant::now());
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Share(paths) if paths == all)));
    let menu = app.shell_target(&app.selected_items(), true, false).unwrap();
    assert_eq!(menu.items, all, "a shell command gets a folder once, without the files inside it");
    let items = vec![all[0].clone(), all[0].join(b"a.txt"), all[2].clone()];
    app.start_confirmed(crate::location::ProviderId::Local, FileOp::Move { items, dest: FsPath::parse(r"C:\D").unwrap() });
    let moved = app.drain_effects().find_map(|e| if let Effect::Provider { req: ProviderRequest::Op { op: FileOp::Move { items, .. }, .. }, .. } = e { Some(items) } else { None });
    assert_eq!(moved.unwrap(), [all[0].clone(), all[2].clone()]);
}

fn answer_probe(app: &mut App, folder: &str, names: &[&str]) {
    let view = app.tab().view_spec;
    let p = app.tab().tree.probes.iter().find(|p| p.rel == folder.as_bytes()).unwrap();
    p.slot.publish(Arc::new(snapshot(p.gen, &Location::parse(r"C:\Work").unwrap(), ViewSpec { tree: false, deep: false, ..view }, names, &[])));
    app.poll();
    frame(app);
}

#[test]
fn a_branch_that_answers_after_the_moved_file_is_shown_does_not_join_the_selection() {
    let mut app = tree_app();
    app.run_action("select.all", Instant::now());
    app.tree_open(false);
    answer_probes(&mut app, &[("alpha", &["a.txt"]), ("beta", &["next.txt", "old.txt"])]);
    pick_nested(&mut app, "beta", "old.txt");
    let op = FileOp::Move { items: vec![FsPath::parse(r"C:\Work\beta\old.txt").unwrap()], dest: FsPath::parse(r"C:\Work\alpha").unwrap() };
    let id = {
        app.drain_effects().for_each(drop);
        let tab = app.tab().id;
        app.start_op_for(tab, op.clone(), crate::undo::Origin::Fresh, super::super::ops::Then::Select);
        app.drain_effects().find_map(|e| if let Effect::Provider { req: ProviderRequest::Op { id, .. }, .. } = e { Some(id) } else { None }).unwrap()
    };
    finish(&mut app, id, op, &[(r"C:\Work\beta\old.txt", r"C:\Work\alpha\old.txt")]);
    deliver(&mut app, &["alpha", "beta", "z.txt"], &[]);
    answer_probe(&mut app, "alpha", &["a.txt", "old.txt"]);
    assert_eq!(picked(&app), ["alpha/old.txt"]);
    answer_probe(&mut app, "beta", &["next.txt"]);
    assert_eq!(picked(&app), ["alpha/old.txt"]);
}

fn search_subfolders(app: &mut App) {
    app.on_event(&Event::Key { key: Key::Char('F'), mods: Mods { ctrl: true, shift: true, alt: false }, pressed: true }, Instant::now());
}

#[test]
fn ctrl_shift_f_filters_subfolders_until_the_filter_closes_and_never_saves_that_view() {
    let mut app = app();
    deliver(&mut app, &["alpha", "z.txt"], &[]);
    app.drain_effects().for_each(drop);
    let saved = app.tab().folder_view();
    search_subfolders(&mut app);
    assert_eq!(listed_deep(&mut app), Some(true));
    assert!(!app.search_active() && app.focus == Focus::Filter);
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "a.txt"), ("alpha\\sub", "s.txt")]);
    app.filter_insert("s.txt");
    frame(&mut app);
    assert_eq!(rows(&app), ["s.txt"]);
    assert_eq!(app.tab().folder_view(), saved, "a new tab, the next start and the folder settings keep the plain view");
    let here = app.tabs.cur;
    app.load_tab(here, None, Instant::now());
    assert_eq!(listed_deep(&mut app), Some(true), "refreshing keeps the subfolders");
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "a.txt"), ("alpha\\sub", "s.txt")]);
    assert_eq!(rows(&app), ["s.txt"]);
    app.close_filter();
    resort(&mut app);
    assert_eq!(rows(&app), ["alpha", "z.txt"]);
    assert!(!app.tab().view_spec.deep);
}

#[test]
fn a_subfolder_search_ends_on_navigation_and_stops_reading_when_closed_early() {
    for (same_for_all, columns) in [(false, false), (true, false), (false, true)] {
        let mut app = app();
        app.prefs.same_for_all = same_for_all;
        deliver(&mut app, &["alpha", "z.txt"], &[]);
        if columns {
            app.set_layout(LayoutMode::Columns);
            resort(&mut app);
        }
        app.drain_effects().for_each(drop);
        search_subfolders(&mut app);
        assert_eq!(listed_deep(&mut app), Some(true));
        app.close_filter();
        assert_eq!(listed_deep(&mut app), Some(false), "closing early lists the folder again instead of reading on");
        deliver(&mut app, &["alpha", "z.txt"], &[]);
        search_subfolders(&mut app);
        app.drain_effects().for_each(drop);
        app.navigate(Location::parse(r"C:\Other").unwrap(), Instant::now());
        assert_eq!(listed_deep(&mut app), Some(false), "same view for all folders: {same_for_all}, columns: {columns}");
        assert!(!app.tab().subfolders && app.tab().deep_search.is_none());
    }
}

#[test]
fn a_subfolders_view_chosen_with_the_button_survives_a_search() {
    let mut app = app();
    deliver(&mut app, &["alpha", "z.txt"], &[]);
    app.run_action("subfolders.toggle", Instant::now());
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "a.txt")]);
    app.drain_effects().for_each(drop);
    search_subfolders(&mut app);
    assert_eq!(listed_deep(&mut app), None, "the subfolders are already there");
    app.close_filter();
    assert!(app.tab().subfolders);
}

#[test]
fn drive_roots_and_huge_folders_search_in_the_window_and_keep_the_typed_text() {
    let mut app = app();
    app.navigate(Location::parse(r"C:\").unwrap(), Instant::now());
    deliver(&mut app, &["Work"], &[]);
    search_subfolders(&mut app);
    assert!(app.search_active() && !app.tab().subfolders);
    app.close_search();
    let work = Location::parse(r"C:\Work").unwrap();
    app.navigate(work.clone(), Instant::now());
    deliver(&mut app, &["alpha"], &[]);
    search_subfolders(&mut app);
    app.filter_insert("rep");
    let t = app.tab();
    let mut snap = snapshot(t.gen, t.location(), t.view_spec, &["alpha"], &[]);
    snap.done = false;
    for i in 0..crate::ui::search::MAX_SUBFOLDER_ITEMS {
        let i = snap.listing.push_nested(b"n", meta(false), 0, if i % 2 == 0 { b"alpha" } else { b"beta" });
        snap.keys.push(snap.listing.name(i));
    }
    sort::sort(&snap.listing, &snap.keys, snap.view, &mut snap.order);
    app.drain_effects().for_each(drop);
    publish(&mut app, snap);
    assert!(app.search_active());
    assert_eq!((app.search_text(), app.search_folder()), ("rep", Some(&work)));
    assert!(!app.tab().subfolders && app.tab().filter.is_none());
    assert_eq!(listed_deep(&mut app), Some(false), "the long listing is given up");
    app.on_event(&Event::Char('o'), Instant::now());
    assert_eq!(app.search_text(), "repo", "typing goes on where it was");
}

#[test]
fn a_tree_searches_subfolders_in_the_window_because_closed_branches_hide_the_matches() {
    let mut app = tree_app();
    app.drain_effects().for_each(drop);
    search_subfolders(&mut app);
    assert!(app.search_active());
    assert_eq!(listed_deep(&mut app), None);
    app.close_search();
    app.set_layout(LayoutMode::Details);
    search_subfolders(&mut app);
    assert!(app.tab().view_spec.deep);
    app.set_layout(LayoutMode::Tree);
    assert!(!app.tab().view_spec.deep, "a tree ends the search below");
}

#[test]
fn folders_served_by_an_agent_search_in_the_window_and_load_branches_one_by_one() {
    let mut saved = Persisted { path: Location::parse("wsl://Ubuntu/home/u").unwrap(), ..Default::default() };
    saved.prefs.defaults.subfolders = true;
    let mut app = App::new(saved, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now());
    assert_eq!(listed_deep(&mut app), Some(false), "the agent lists one folder at a time");
    deliver(&mut app, &["alpha", "z.txt"], &[]);
    assert!(!app.tab().title().ends_with(" [...]"));
    search_subfolders(&mut app);
    assert!(app.search_active());
    app.close_search();
    app.run_action("subfolders.toggle", Instant::now());
    assert!(app.search_active(), "the shortcut searches below the folder too");
    app.close_search();
    app.set_layout(LayoutMode::Tree);
    resort(&mut app);
    app.drain_effects().for_each(drop);
    focus(&mut app, "alpha");
    app.tree_open(false);
    assert_eq!(listed_deep(&mut app), Some(false), "the branch is asked for");
    assert!(!app.available("subfolders.toggle"));
}

#[test]
fn an_archive_inside_wsl_still_lists_its_subfolders() {
    let mut saved = Persisted { path: Location::parse("wsl://Ubuntu/home/u/project.zip").unwrap(), ..Default::default() };
    saved.prefs.defaults.subfolders = true;
    let mut app = App::new(saved, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now());
    assert_eq!(listed_deep(&mut app), Some(true), "archives are read by Flit itself, not by the agent");
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "a.txt")]);
    assert!(app.available("subfolders.toggle") && app.tab().title().ends_with(" [...]"));
    app.run_action("subfolders.toggle", Instant::now());
    assert!(!app.tab().deep());
    search_subfolders(&mut app);
    assert!(app.search_active());
}

#[test]
fn suggestions_and_parent_columns_never_list_subfolders() {
    let mut app = app();
    deliver(&mut app, &["alpha", "z.txt"], &[]);
    app.drain_effects().for_each(drop);
    app.run_action("subfolders.toggle", Instant::now());
    app.set_layout(LayoutMode::Columns);
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "a.txt")]);
    let listed: Vec<_> = app.drain_effects().filter_map(|e| if let Effect::Provider { req: ProviderRequest::List { path, view, .. }, .. } = e { Some((path.display().into_owned(), view.deep)) } else { None }).collect();
    assert!(listed.contains(&(r"C:\".to_owned(), false)), "the column of the parent shows its own items: {listed:?}");
    assert!(listed.iter().all(|(path, deep)| *deep == (path == r"C:\Work")), "{listed:?}");
    let work = Location::parse(r"C:\Work").unwrap();
    assert!(matches!(app.listing(&work), crate::ui::address::Listed::Pending), "rows of subfolders are not items of the folder itself");
    assert_eq!(listed_deep(&mut app), Some(false));
    app.navigate(work.join(b"alpha"), Instant::now());
    app.drain_effects().for_each(drop);
    deliver(&mut app, &["a.txt"], &[]);
    let parent = app.tab().panes.iter().find(|p| p.loc == work).unwrap();
    assert!(parent.view.is_none(), "the column lists the folder again without its subfolders");
    assert_eq!(listed_deep(&mut app), Some(false));
}

#[test]
fn turning_hidden_items_on_reads_a_listing_with_subfolders_again() {
    let mut app = app();
    deliver(&mut app, &["alpha"], &[]);
    app.drain_effects().for_each(drop);
    app.run_action("view.hidden", Instant::now());
    assert_eq!(listed_deep(&mut app), None, "a plain listing already holds its hidden items");
    app.run_action("view.hidden", Instant::now());
    resort(&mut app);
    app.run_action("subfolders.toggle", Instant::now());
    deliver(&mut app, &["alpha"], &[("alpha", "a.txt")]);
    app.drain_effects().for_each(drop);
    app.run_action("view.hidden", Instant::now());
    assert_eq!(listed_deep(&mut app), Some(true), "folders hidden before were not read");
    deliver(&mut app, &["alpha"], &[("alpha", "a.txt")]);
    app.run_action("view.hidden", Instant::now());
    assert_eq!(listed_deep(&mut app), None, "hiding needs no reading");
    resort(&mut app);
    app.run_action("view.dotfiles", Instant::now());
    resort(&mut app);
    app.run_action("view.dotfiles", Instant::now());
    assert_eq!(listed_deep(&mut app), Some(true));
}

#[test]
fn every_subfolder_search_reads_the_subfolders_again() {
    let mut app = app();
    deliver(&mut app, &["alpha", "z.txt"], &[]);
    search_subfolders(&mut app);
    deliver(&mut app, &["alpha", "z.txt"], &[("alpha", "old.txt")]);
    app.close_filter();
    resort(&mut app);
    search_subfolders(&mut app);
    assert_eq!(listed_deep(&mut app), Some(true), "nothing watches subfolders, so their items may be stale");
}

#[test]
fn closing_a_subfolder_search_keeps_the_focused_row_in_view() {
    let mut app = app();
    let (top, nested): (Vec<_>, Vec<_>) = ((0..200).map(|i| format!("m{i:03}.txt")).collect(), (0..2000).map(|i| format!("a{i:04}.txt")).collect());
    let (top, nested): (Vec<_>, Vec<_>) = (top.iter().map(String::as_str).collect(), nested.iter().map(|n| ("alpha", n.as_str())).collect());
    deliver(&mut app, &top, &[]);
    search_subfolders(&mut app);
    deliver(&mut app, &top, &nested);
    focus(&mut app, "m100.txt");
    app.drain_effects().for_each(drop);
    app.close_filter();
    frame(&mut app);
    assert_eq!(rows(&app).len(), 200, "the long list is gone at once");
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Resort { .. })));
    app.tab_mut().scroll = app.tab().scroll_target;
    let row = app.row_rect(100).unwrap();
    assert!(row.y >= app.layout.list.y && row.bottom() <= app.layout.list.bottom(), "{row:?}");
}

#[test]
fn a_subfolder_search_keeps_the_selection_the_awaited_item_and_the_top_of_the_results() {
    let mut app = app();
    let names = ["a.txt", "b.txt", "c.txt", "z.txt"];
    deliver(&mut app, &names, &[]);
    focus(&mut app, "a.txt");
    for i in [1, 2] {
        app.tab_mut().view.as_mut().unwrap().set_selected(i, true);
    }
    search_subfolders(&mut app);
    deliver(&mut app, &names, &[]);
    app.close_filter();
    resort(&mut app);
    assert_eq!(picked(&app), ["/a.txt", "/b.txt", "/c.txt"]);
    let other = Location::parse(r"C:\Other").unwrap();
    app.dispatch(vec![crate::open::Route { folder: other, select: Some(b"b.txt".to_vec()) }], crate::open::OpenTarget::CurrentTab, Instant::now());
    search_subfolders(&mut app);
    deliver(&mut app, &names, &[]);
    assert_eq!(picked(&app), ["/b.txt"], "an item to show survives a search started before the folder arrives");
    let many: Vec<_> = (0..300).map(|i| format!("f{i:03}.txt")).collect();
    let many: Vec<_> = many.iter().map(String::as_str).collect();
    app.navigate(Location::parse(r"C:\Many").unwrap(), Instant::now());
    deliver(&mut app, &many, &[]);
    (app.tab_mut().scroll, app.tab_mut().scroll_target) = (3000.0, 3000.0);
    search_subfolders(&mut app);
    let t = app.tab();
    let mut part = snapshot(t.gen, t.location(), t.view_spec, &many, &[]);
    part.done = false;
    publish(&mut app, part);
    app.filter_insert("f");
    deliver(&mut app, &many, &[]);
    assert_eq!(app.tab().scroll_target, 0.0, "the end of the reading does not move the results");
}

fn publish(app: &mut App, snap: DirSnapshot) {
    app.tab().slot.publish(Arc::new(snap));
    app.poll();
}

#[test]
fn folders_of_an_opened_branch_are_counted() {
    let sized = |app: &mut App| -> Vec<String> {
        let items = app.drain_effects().filter_map(|e| if let Effect::Provider { req: ProviderRequest::DirSizes { items, .. }, .. } = e { Some(items) } else { None }).flatten();
        items.map(|(_, rel)| String::from_utf8_lossy(&rel).into_owned()).collect()
    };
    let mut app = tree_app();
    app.run_action("view.auto_sizes", Instant::now());
    assert_eq!(sized(&mut app), ["alpha", "beta"]);
    focus(&mut app, "alpha");
    app.tree_open(false);
    answer_probes(&mut app, &[("alpha", &["inner", "a.txt"])]);
    assert_eq!(sized(&mut app), [r"alpha\inner"]);
    let mut app = tree_app();
    deliver(&mut app, &["alpha", "beta"], &[("alpha", "inner"), ("beta", "late")]);
    app.tab_mut().deep_gen = app.tab().gen;
    app.run_action("view.auto_sizes", Instant::now());
    assert_eq!(sized(&mut app), ["alpha", "beta"]);
    focus(&mut app, "beta");
    app.tree_open(false);
    assert_eq!(sized(&mut app), [r"beta\late"], "a branch read earlier is counted when it opens");
}
