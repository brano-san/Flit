use super::{branch, Entries};
use crate::location::Location;
use crate::path::FsPath;
use crate::provider::{Launch, ProviderRequest};
use crate::tags::TagRequest;
use crate::input::{Event, Key, Mods, MouseButton};
use crate::listing::{attr, DirSnapshot, Listing, Meta};
use crate::sort::{self, CaseMode, SortKeys};
use crate::text::tests::Mono;
use crate::text::Gfx;
use crate::ui::layouts::LayoutMode;
use crate::ui::{App, Effect, Persisted};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Tree,
    Deep,
}

const PLACES: [(&str, bool); 3] = [(r"C:\Work", false), ("/home/u", true), ("wsl://Ubuntu/home/u", false)];

fn now() -> Instant {
    Instant::now()
}

fn frame(app: &mut App) {
    app.frame(&mut Gfx::new(Mono, 1024), now());
}

fn meta(name: &str) -> Meta {
    Meta { attrs: if name.contains('.') { attr::EXEC } else { attr::DIR }, size: 10, ..Default::default() }
}

fn nested_app(place: &str, unix: bool, shape: Shape) -> App {
    let mut app = App::new(Persisted { path: Location::parse(place).unwrap(), ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), now());
    app.caps.unix_paths = unix;
    app.warn_extension_change = false;
    match shape {
        Shape::Tree => app.set_layout(LayoutMode::Tree),
        Shape::Deep => app.toggle_subfolders(),
    }
    let t = app.tab_mut();
    let sep = crate::view::separator(t.location().path().kind()) as char;
    let inner = format!("alpha{sep}inner");
    t.open_branch(b"alpha".to_vec());
    t.open_branch(inner.clone().into_bytes());
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for (folder, name) in [("", "alpha"), ("", "inner"), ("", "same.exe"), ("alpha", "inner"), ("alpha", "same.exe"), (&inner, "same.exe"), (&inner, "other.exe")] {
        let i = if folder.is_empty() { listing.push(name.as_bytes(), meta(name)) } else { listing.push_nested(name.as_bytes(), meta(name), 0, folder.as_bytes()) };
        keys.push(listing.name(i));
    }
    let view = t.view_spec;
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    app.poll();
    app.shape_view();
    frame(&mut app);
    app.drain_effects().for_each(drop);
    app
}

fn pick(app: &mut App, items: &[(&str, &str)]) {
    let sep = app.tab().view.as_ref().unwrap().separator();
    let v = app.tab_mut().view.as_mut().unwrap();
    v.clear_selection();
    for &(folder, name) in items {
        let folder: Vec<u8> = folder.bytes().map(|b| if b == b'/' { sep } else { b }).collect();
        let i = (0..v.listing().len() as u32).find(|&i| v.listing().folder(i) == folder && v.listing().name(i) == name.as_bytes()).unwrap();
        assert!(v.is_visible(i), "{folder:?} {name}");
        v.set_selected(i, true);
        v.focus = Some(i);
    }
}

fn at(app: &App, rel: &str) -> Location {
    rel.split('/').fold(app.tab().location().clone(), |dir, part| dir.join(part.as_bytes()))
}

fn native(app: &App, rel: &str) -> String {
    at(app, rel).to_windows().unwrap().display().into_owned()
}

fn touched(app: &mut App) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |p: &FsPath| out.push(p.display().into_owned());
    for e in app.drain_effects() {
        match e {
            Effect::SetClipboardFiles { paths, .. } | Effect::StartDrag(paths) | Effect::Share(paths) | Effect::Properties(paths) => paths.iter().for_each(&mut add),
            Effect::QuickView(p) => add(&p),
            Effect::ShellMenu(m) => m.items.iter().for_each(&mut add),
            Effect::SetClipboard(text) => text.lines().for_each(|line| add(&Location::parse(line.trim_matches('"')).unwrap().to_windows().unwrap())),
            Effect::NewWindow(routes) => routes.iter().for_each(|r| add(r.folder.path())),
            Effect::Tags(TagRequest::Set { items, .. }) => items.iter().for_each(&mut add),
            Effect::Provider { req, .. } => match req {
                ProviderRequest::Op { op, .. } => {
                    op.all_paths(|p| {
                        add(p);
                        true
                    });
                }
                ProviderRequest::Open { path, .. } | ProviderRequest::List { path, .. } => add(&path),
                ProviderRequest::Hash { file, .. } => add(&file),
                ProviderRequest::Measure { items, .. } => items.iter().for_each(|(p, _)| add(p)),
                ProviderRequest::Access { items, .. } => items.iter().for_each(&mut add),
                ProviderRequest::Launch { launch, .. } => match launch {
                    Launch::Terminal { dirs, .. } => dirs.iter().for_each(&mut add),
                    Launch::RunInTerminal { program } => add(&program),
                    Launch::Reveal { item, .. } => add(&item),
                    _ => {}
                },
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn each(mut check: impl FnMut(&mut App, &str)) {
    for (place, unix) in PLACES {
        let agent = Location::parse(place).unwrap().provider() != crate::location::ProviderId::Local;
        for shape in [Shape::Tree, Shape::Deep].into_iter().filter(|shape| !agent || *shape == Shape::Tree) {
            let mut app = nested_app(place, unix, shape);
            check(&mut app, &format!("{place} {shape:?}"));
        }
    }
}

fn wrong_paths(actions: &[&str], items: &[(&str, &str)], rels: &[&str], provider_paths: bool) -> Vec<String> {
    let mut wrong = Vec::new();
    for action in actions {
        each(|app, place| {
            if !app.available(action) {
                return;
            }
            pick(app, items);
            assert!(app.run_action(action, now()), "{action} at {place}");
            let got = touched(app);
            let expected: Vec<String> = rels.iter().map(|rel| if provider_paths { at(app, rel).path().display().into_owned() } else { native(app, rel) }).collect();
            if got != expected {
                wrong.push(format!("{action} at {place}: {got:?} instead of {expected:?}"));
            }
        });
    }
    wrong
}

#[test]
fn actions_on_a_nested_file_name_that_file_and_not_its_root_namesake() {
    let actions = ["file.copy", "file.cut", "file.share", "item.copy_path", "file.run_in_terminal", "item.open_containing", "file.hashes"];
    let wrong = wrong_paths(&actions, &[("alpha", "same.exe")], &["alpha/same.exe"], false);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn file_operations_on_a_nested_file_name_that_file_and_not_its_root_namesake() {
    let wrong = wrong_paths(&["item.trash", "item.open"], &[("alpha", "same.exe")], &["alpha/same.exe"], true);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn actions_on_a_nested_folder_name_that_folder_and_not_its_root_namesake() {
    let wrong = wrong_paths(&["app.terminal", "file.copy"], &[("alpha", "inner")], &["alpha/inner"], false);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    each(|app, place| {
        pick(app, &[("alpha", "inner")]);
        let (i, expected) = (app.tab().view.as_ref().unwrap().focus.unwrap(), at(app, "alpha/inner"));
        app.open_entry(i, now());
        assert_eq!(app.tab().location(), &expected, "{place}");
    });
}

#[test]
fn a_selection_across_folders_keeps_every_folder() {
    let items = [("", "same.exe"), ("alpha", "same.exe"), ("alpha/inner", "same.exe")];
    let rels = ["same.exe", "alpha/same.exe", "alpha/inner/same.exe"];
    let wrong = wrong_paths(&["file.copy"], &items, &rels, false);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    each(|app, place| {
        pick(app, &items);
        let shown = |app: &App| app.tab().view.as_ref().unwrap().rows().iter().filter_map(|&i| app.tab().entry_location(i)).map(|l| l.to_windows().unwrap().display().into_owned()).collect::<Vec<_>>();
        let picked = rels.map(|rel| native(app, rel));
        let expected: Vec<String> = shown(app).into_iter().filter(|path| picked.contains(path)).collect();
        assert_eq!(expected.len(), rels.len());
        assert!(app.run_action("item.copy_path", now()));
        assert_eq!(touched(app), expected, "{place}: the order on the screen");
    });
}

#[test]
fn paths_published_to_plugins_and_drop_targets_keep_the_nested_folder() {
    each(|app, place| {
        pick(app, &[("alpha", "same.exe")]);
        let expected = at(app, "alpha/same.exe").to_windows().unwrap();
        assert_eq!(app.selection_paths(), (vec![expected.clone()], Some(expected.clone())), "{place}");
        assert_eq!(app.selection_source()(), (vec![expected.clone()], Some(expected.clone())), "{place}");
        let i = app.tab().view.as_ref().unwrap().focus.unwrap();
        assert_eq!(app.tab().entry_location(i), Some(at(app, "alpha/same.exe")), "{place}");
    });
}

#[test]
fn renaming_a_nested_file_renames_that_file() {
    each(|app, place| {
        for (rel, folder) in [("alpha/same.exe", "alpha"), ("alpha/inner/same.exe", "alpha/inner")] {
            pick(app, &[(folder, "same.exe")]);
            app.rename_focused();
            app.on_event(&Event::Key { key: Key::Char('A'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true }, now());
            "new.exe".chars().for_each(|c| app.on_event(&Event::Char(c), now()));
            app.on_event(&Event::Key { key: Key::Enter, mods: Mods::default(), pressed: true }, now());
            assert_eq!(touched(app), [at(app, rel).path().display().into_owned()], "{place}");
        }
    });
}

#[test]
fn a_nested_name_is_taken_only_by_a_neighbour_in_its_own_folder() {
    let mut app = nested_app(r"C:\Work", false, Shape::Tree);
    pick(&mut app, &[("alpha/inner", "same.exe")]);
    app.rename_focused();
    app.on_event(&Event::Key { key: Key::Char('A'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true }, now());
    "other.exe".chars().for_each(|c| app.on_event(&Event::Char(c), now()));
    app.on_event(&Event::Key { key: Key::Enter, mods: Mods::default(), pressed: true }, now());
    assert!(app.is_renaming());
    assert!(touched(&mut app).is_empty());
}

#[test]
fn renaming_several_nested_files_keeps_each_folder() {
    each(|app, place| {
        pick(app, &[("alpha", "same.exe"), ("alpha/inner", "same.exe")]);
        app.rename_focused();
        app.on_event(&Event::Key { key: Key::Char('A'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true }, now());
        "new.exe".chars().for_each(|c| app.on_event(&Event::Char(c), now()));
        app.on_event(&Event::Key { key: Key::Enter, mods: Mods::default(), pressed: true }, now());
        let expected: Vec<String> = ["alpha/same.exe", "alpha/inner/same.exe"].iter().map(|r| at(app, r).path().display().into_owned()).collect();
        let got = touched(app);
        assert!(expected.iter().all(|p| got.contains(p)), "{place}: {got:?}");
        assert!(!got.contains(&at(app, "same.exe").path().display().into_owned()), "{place}: {got:?}");
    });
}

#[test]
fn renaming_nested_files_numbers_every_folder_from_one() {
    let mut app = nested_app(r"C:\Work", false, Shape::Tree);
    pick(&mut app, &[("alpha", "same.exe"), ("alpha/inner", "same.exe"), ("alpha/inner", "other.exe")]);
    app.rename_focused();
    app.on_event(&Event::Key { key: Key::Char('A'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true }, now());
    "same".chars().for_each(|c| app.on_event(&Event::Char(c), now()));
    app.on_event(&Event::Key { key: Key::Enter, mods: Mods::default(), pressed: true }, now());
    let targets: Vec<String> = app.drain_effects().filter_map(|e| if let Effect::Provider { req: ProviderRequest::Op { op: crate::provider::FileOp::MoveTo(pairs), .. }, .. } = e { Some(pairs) } else { None }).flatten().map(|(_, to)| to.display().into_owned()).collect();
    let mut sorted = targets.clone();
    sorted.sort();
    assert_eq!(sorted, [r"C:\Work\alpha\inner\same (1).exe", r"C:\Work\alpha\inner\same (2).exe", r"C:\Work\alpha\same (1).exe"]);
}

#[test]
fn dragging_a_nested_file_drags_that_file() {
    each(|app, place| {
        pick(app, &[("alpha", "same.exe")]);
        let v = app.tab().view.as_ref().unwrap();
        let row = v.row_of(v.focus.unwrap()).unwrap();
        let c = app.row_rect(row).unwrap();
        let (x, y) = (c.x + 120.0, c.y + c.h / 2.0);
        app.on_event(&Event::MouseDown { x, y, button: MouseButton::Right, clicks: 1 }, now());
        app.on_event(&Event::MouseMove { x: x + 40.0, y: y + 40.0 }, now());
        assert_eq!(touched(app), [native(app, "alpha/same.exe")], "{place}");
    });
}

fn library(roots: &[(&str, &str)]) -> (Listing, Location) {
    let mut l = Listing::default();
    for (name, folder) in roots {
        l.push(name.as_bytes(), Meta { attrs: attr::DIR, ..Default::default() });
        l.names.extend_from_slice(folder.as_bytes());
    }
    (l, Location::parse(r"C:\Libraries\Music.library-ms").unwrap())
}

#[test]
fn a_folder_opened_in_a_library_is_listed_where_it_really_is() {
    let (l, at) = library(&[("Album", r"D:\Music"), ("Live", r"E:\Music")]);
    assert_eq!(branch(&l, &at, b"Album"), Location::parse(r"D:\Music\Album"));
    assert_eq!(branch(&l, &at, br"Live\2020\May"), Location::parse(r"E:\Music\Live\2020\May"));
    assert_eq!(branch(&l, &at, b"Absent"), None);
}

#[test]
fn a_library_folder_name_found_in_two_places_is_not_guessed() {
    let (l, at) = library(&[("Album", r"D:\Music"), ("Album", r"E:\Music")]);
    assert_eq!(branch(&l, &at, b"Album"), None);
    assert_ne!(l.key(0), l.key(1));
    assert_eq!(Entries::new(&l, &at).location(1), Location::parse(r"E:\Music\Album"));
}

#[test]
fn folders_opened_under_the_computer_start_at_their_drive_or_mount() {
    let at = Location::from_local(FsPath::computer());
    let l = Listing::default();
    assert_eq!(branch(&l, &at, br"C:\Users"), Location::parse(r"C:\Users"));
    assert_eq!(branch(&l, &at, b"/mnt/disk\0music\0live"), Location::parse("/mnt/disk/music/live"));
}
