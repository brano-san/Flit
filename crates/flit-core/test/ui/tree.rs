use super::*;
use crate::input::{Event, Key, Mods, MouseButton};
use crate::listing::{attr, DirSnapshot, Listing, Meta};
use crate::location::Location;
use crate::sort::{self, CaseMode, SortKeys, ViewSpec};
use crate::text::tests::Mono;
use crate::text::Gfx;
use crate::ui::layouts::ZOOM_TREE;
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
