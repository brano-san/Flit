use super::*;
use super::folders::FOLDER_VIEWS_CAP;
use std::sync::Arc;
use crate::input::{Event, Mods};
use crate::listing::{DirSnapshot, Meta};
use crate::provider::{ProviderEvent, ProviderRequest};
use crate::sort::{CaseMode, SortKeys};
use crate::text::tests::Mono;
use crate::ui::{Persisted, SearchKey, SearchRequest};

fn loc(s: &str) -> Location {
    Location::parse(s).unwrap()
}

fn app_at(path: &str) -> App {
    App::new(Persisted { path: loc(path), ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now())
}

fn frame(app: &mut App) {
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
}

fn deliver_with(app: &mut App, items: &[(&str, u64, bool)], error: Option<FsError>) -> Vec<Effect> {
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for &(n, size, dir) in items {
        let i = listing.push(n.as_bytes(), Meta { size, attrs: if dir { crate::listing::attr::DIR } else { 0 }, ..Default::default() });
        keys.push(listing.name(i));
    }
    let view = t.view_spec;
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view, done: true, error, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    app.poll();
    frame(app);
    app.drain_effects().collect()
}

fn deliver(app: &mut App, items: &[(&str, u64, bool)]) {
    deliver_with(app, items, None);
}

fn resort_now(app: &mut App) {
    let job = app.drain_effects().filter_map(|e| if let Effect::Resort { tab, gen, view, snap } = e { Some((tab, gen, view, snap)) } else { None }).next_back();
    let (tab, gen, view, snap) = job.expect("resort requested");
    let mut order = Vec::new();
    sort::sort(&snap.listing, &snap.keys, view, &mut order);
    app.on_resorted(tab, gen, view, snap.listing.len(), order);
}

fn run(app: &mut App, id: &str) {
    assert!(app.run_action(id, Instant::now()), "{id}");
}

fn press_key(app: &mut App, key: crate::input::Key, mods: Mods) {
    app.on_event(&Event::Key { key, mods, pressed: true }, Instant::now());
    app.on_event(&Event::Key { key, mods: Mods::default(), pressed: false }, Instant::now());
}

fn line_y(app: &App, line: usize) -> f32 {
    app.layout.list.y + (line as f32 + 0.5) * app.layout.row_h
}

fn click_line(app: &mut App, dx: f32, line: usize, button: MouseButton) {
    let (x, y) = (app.layout.cols[0].x + dx, line_y(app, line));
    click(app, x, y, button);
}

fn click(app: &mut App, x: f32, y: f32, button: MouseButton) {
    app.on_event(&Event::MouseDown { x, y, button, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x, y, button }, Instant::now());
}

fn listed(app: &App, of: impl Fn(&DirView) -> Vec<u32>) -> Vec<String> {
    let v = app.tab().view.as_ref().unwrap();
    of(v).into_iter().map(|i| String::from_utf8_lossy(v.listing().name(i)).into_owned()).collect()
}

fn names(app: &App) -> Vec<String> {
    listed(app, |v| v.rows().to_vec())
}

fn selected(app: &App) -> Vec<String> {
    listed(app, |v| v.selected().collect())
}

fn menu_of(app: &mut App) -> ShellMenu {
    app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m) } else { None }).expect("menu shown")
}

fn commands(items: &[MenuItem]) -> Vec<(String, bool)> {
    items
        .iter()
        .flat_map(|i| match i {
            MenuItem::Command { label, checked, .. } => vec![(label.clone(), *checked)],
            MenuItem::Submenu { items, .. } => commands(items),
            MenuItem::Header(_) | MenuItem::Separator => Vec::new(),
        })
        .collect()
}

fn group_labels(app: &App) -> Vec<String> {
    let v = app.tab().view.as_ref().unwrap();
    let arena = Bump::new();
    v.groups().iter().map(|g| format!("{} {}", app.group_label(&arena, v, g), g.count)).collect()
}

#[test]
fn grouping_adds_counted_headers_that_collapse_on_click() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[("b.txt", 10, false), ("a.rs", 20_000, false), ("src", 0, true), ("c.TXT", 30, false)]);
    run(&mut app, "view.group.type");
    resort_now(&mut app);
    assert_eq!(group_labels(&app), ["File folder 1", "RS File 1", "TXT File 2"]);
    assert_eq!(names(&app), ["src", "a.rs", "b.txt", "c.TXT"]);
    assert_eq!(app.tab().view.as_ref().unwrap().lines(), 7);
    let x = app.layout.cols[0].x + 100.0;
    assert_eq!([0, 1, 4, 6].map(|n| app.hit(x, line_y(&app, n))), [Hit::Group(0), Hit::Row(0), Hit::Group(2), Hit::Row(3)]);
    let at = app.cs(13.0);
    click_line(&mut app, at, 4, MouseButton::Left);
    assert_eq!(names(&app), ["src", "a.rs"]);
    assert_eq!(app.tab().view.as_ref().unwrap().lines(), 5);
    let c = app.tab().view.as_ref().unwrap().all_counts();
    assert_eq!(c.dirs + c.files, 4, "collapsed items still count");
    frame(&mut app);
    let at = app.cs(13.0);
    click_line(&mut app, at, 4, MouseButton::Left);
    assert_eq!(names(&app).len(), 4);
    run(&mut app, "view.group.size");
    resort_now(&mut app);
    assert_eq!(group_labels(&app), ["Small (16 KB - 1 MB) 1", "Tiny (1 B - 16 KB) 2", "Unspecified 1"], "folders without a size come last");
    run(&mut app, "view.sort.descending");
    resort_now(&mut app);
    assert_eq!(group_labels(&app)[0], "Small (16 KB - 1 MB) 1", "the order of groups is fixed");
    run(&mut app, "view.group.modified");
    resort_now(&mut app);
    assert_eq!(group_labels(&app), ["Unspecified 4"]);
    run(&mut app, "view.group.name");
    resort_now(&mut app);
    assert_eq!(group_labels(&app), ["A - H 3", "Q - Z 1"]);
    run(&mut app, "view.group.none");
    resort_now(&mut app);
    assert!(app.tab().view.as_ref().unwrap().groups().is_empty());
}

#[test]
fn views_are_remembered_per_folder_and_new_folders_use_the_defaults() {
    let mut app = app_at(r"C:\a");
    app.set_view_mode(ViewMode::Folder);
    let now = Instant::now();
    run(&mut app, "view.sort.size");
    run(&mut app, "view.group.type");
    app.navigate(loc(r"C:\b"), now);
    assert_eq!((app.tab().view_spec.sort, app.tab().view_spec.group), (SortSpec::default(), GroupSpec::default()));
    run(&mut app, "view.sort.descending");
    app.drain_effects().for_each(drop);
    app.go_history(false, now);
    assert_eq!((app.tab().view_spec.sort.field, app.tab().view_spec.group.field), (SortField::Size, GroupField::Type));
    let listing_view = app.drain_effects().find_map(|e| match e {
        Effect::Provider { req: ProviderRequest::List { view, .. }, .. } => Some(view),
        _ => None,
    });
    assert_eq!(listing_view.map(|v| (v.sort.field, v.group.field)), Some((SortField::Size, GroupField::Type)), "the folder is listed with its own view");
    app.go_history(true, now);
    assert!(app.tab().view_spec.sort.descending);
    assert_eq!(app.persisted().folders.len(), 1, "only the folder with a saved view is remembered");
    run(&mut app, "view.set_default");
    app.navigate(loc(r"C:\c"), now);
    assert!(app.tab().view_spec.sort.descending, "new folders open with the default view");
    run(&mut app, "view.same_for_all");
    run(&mut app, "view.sort.type");
    app.navigate(loc(r"C:\a"), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Type, "one view for every folder");
    assert_eq!(app.folder_views().get(folder_key(&loc(r"C:\a"))).unwrap().sort.field, SortField::Size, "the remembered view is kept");
    run(&mut app, "view.same_for_all");
    app.refresh(now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Size);
}

#[test]
fn the_folder_store_is_bounded_and_keeps_recent_folders() {
    let store = FolderViews::default();
    for k in 0..FOLDER_VIEWS_CAP as u64 {
        store.put(k, FolderView::default());
    }
    assert!(store.get(0).is_some());
    store.put(u64::MAX, FolderView::default());
    assert!(store.len() <= FOLDER_VIEWS_CAP * 3 / 4 + 1);
    assert!(store.get(0).is_some() && store.get(u64::MAX).is_some() && store.get(1).is_none(), "the least recently used folders go first");
    assert_eq!(folder_key(&loc(r"C:\Docs")), folder_key(&loc(r"c:\docs")));
    assert_ne!(folder_key(&loc(r"C:\Docs")), folder_key(&loc("wsl://Ubuntu/Docs")));
}

#[test]
fn the_header_menu_shows_hides_and_fits_columns_and_the_bin_keeps_its_own() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    app.set_view_mode(ViewMode::Folder);
    deliver(&mut app, &[("a.txt", 10, false)]);
    let h = app.layout.cols[1];
    click(&mut app, h.x + 20.0, h.y + h.h / 2.0, MouseButton::Right);
    let menu = menu_of(&mut app);
    assert!(!menu.shell && menu.items.is_empty());
    let want = [
        ("Shift Column Left", false),
        ("Shift Column Right", false),
        ("Size Column To Fit", false),
        ("Close Column", false),
        ("Size All Columns To Fit", false),
        ("Restore Default Columns", false),
        ("Name", true),
        ("Type", true),
        ("Size", true),
        ("Folders", true),
        ("Files", true),
        ("Date Created", false),
        ("Date Modified", true),
        ("Date Accessed", false),
        ("Volume Usage", false),
        ("Folder Usage", false),
        ("Tags", false),
        ("Attributes", false),
        ("Dimensions", false),
        ("Length", false),
        ("Contributing artists", false),
        ("File version", false),
        ("Date taken", false),
        ("Camera model", false),
        ("Album", false),
        ("Title", false),
        ("Authors", false),
        ("Company", false),
        ("Always size columns to fit", false),
    ];
    assert_eq!(commands(&menu.menu), want.map(|(l, c)| (l.to_owned(), c)));
    let disabled: Vec<bool> = menu.menu.iter().filter_map(|m| if let MenuItem::Command { disabled, .. } = m { Some(*disabled) } else { None }).collect();
    assert_eq!((disabled[0], disabled[1], disabled[2], disabled[5], disabled[6]), (true, false, false, true, true), "Type cannot move left of Name, defaults cannot be restored, Name always shows");
    let name = app.layout.cols[0];
    click(&mut app, name.x + 20.0, name.y + name.h / 2.0, MouseButton::Right);
    let menu = menu_of(&mut app);
    let disabled: Vec<bool> = menu.menu.iter().filter_map(|m| if let MenuItem::Command { disabled, .. } = m { Some(*disabled) } else { None }).collect();
    assert_eq!(&disabled[..4], [true, true, false, true], "Name stays first and always shows, but it can be sized to fit");
    click(&mut app, h.x + 20.0, h.y + h.h / 2.0, MouseButton::Right);
    menu_of(&mut app);
    app.on_event(&Event::MenuCommand(11), Instant::now());
    assert_eq!(app.columns(), [Column::Name, Column::Type, Column::Modified, Column::Folders, Column::Files, Column::Size, Column::Created]);
    assert_eq!(app.layout.columns, app.columns());
    let h = app.layout.cols[1];
    click(&mut app, h.x + 20.0, h.y + h.h / 2.0, MouseButton::Right);
    menu_of(&mut app);
    app.on_event(&Event::MenuCommand(1), Instant::now());
    assert_eq!(app.columns(), [Column::Name, Column::Modified, Column::Type, Column::Folders, Column::Files, Column::Size, Column::Created], "Shift Column Right");
    let t = app.layout.cols[2];
    app.on_event(&Event::MouseDown { x: t.x + 20.0, y: t.y + 5.0, button: MouseButton::Middle, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x: t.x + 20.0, y: t.y + 5.0, button: MouseButton::Middle }, Instant::now());
    assert_eq!(app.columns(), [Column::Name, Column::Modified, Column::Folders, Column::Files, Column::Size, Column::Created], "a middle click closes the column");
    click(&mut app, h.x + 20.0, h.y + h.h / 2.0, MouseButton::Right);
    menu_of(&mut app);
    app.on_event(&Event::MenuCommand(5), Instant::now());
    assert_eq!(app.columns(), [Column::Name, Column::Type, Column::Modified, Column::Folders, Column::Files, Column::Size], "Restore Default Columns");
    run(&mut app, "view.column.created");
    run(&mut app, "view.column.type");
    run(&mut app, "view.columns.fit");
    frame(&mut app);
    let w = app.tab().columns.widths;
    assert_eq!([Column::Modified, Column::Created, Column::Size].map(|c| w[c as usize]), [170.0, 160.0, 80.0]);
    let k = app.layout.columns.iter().position(|&c| c == Column::Size).unwrap();
    let displayed = app.layout.cols[k].w / app.content_px();
    let other_widths: Vec<_> = app.layout.columns.iter().zip(&app.layout.cols).filter(|(c, _)| **c != Column::Size).map(|(&c, r)| (c, r.w / app.content_px())).collect();
    let expected = displayed - 25.0;
    let (sx, sy) = (app.layout.cols[k].right(), h.y + h.h / 2.0);
    app.on_event(&Event::MouseDown { x: sx, y: sy, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseMove { x: sx - 25.0, y: sy }, Instant::now());
    app.on_event(&Event::MouseUp { x: sx - 25.0, y: sy, button: MouseButton::Left }, Instant::now());
    assert_eq!(app.tab().columns.width(Column::Size), expected);
    for (col, width) in other_widths {
        assert_eq!(app.tab().columns.width(col), width);
    }
    app.navigate(Location::recycle_bin(), Instant::now());
    deliver(&mut app, &[]);
    assert_eq!(app.columns(), BIN_COLUMNS);
    assert_eq!(app.tab().columns.width(Column::Size), 90.0);
    app.go_history(false, Instant::now());
    assert_eq!((app.tab().columns.width(Column::Size), app.tab().columns.shown(Column::Type)), (expected, false));
}

#[test]
fn the_recycle_bin_background_menu_offers_view_commands_without_shell_items() {
    let mut app = app_at("shell:RecycleBinFolder");
    deliver(&mut app, &[("old", 0, true)]);
    click_line(&mut app, 100.0, 6, MouseButton::Right);
    let menu = menu_of(&mut app);
    assert!(!menu.shell);
    let labels: Vec<String> = commands(&menu.menu).into_iter().map(|c| c.0).collect();
    for want in ["Original location", "Date deleted", "Show files first", "Refresh", "Empty Recycle Bin", "Restore all items", "Properties"] {
        assert!(labels.iter().any(|l| l == want), "{want} missing from {labels:?}");
    }
    assert!(!labels.iter().any(|l| l == "Paste"), "{labels:?}");
}

#[test]
fn selection_commands_checkboxes_and_hover_select() {
    let mut app = app_at(r"C:\x");
    app.prefs.checkboxes = false;
    deliver(&mut app, &[("a", 1, false), ("b", 1, false), ("c", 1, false)]);
    app.run_action("select.invert", Instant::now());
    assert_eq!(selected(&app), ["a", "b", "c"]);
    let x = app.layout.cols[0].x + 100.0;
    click_line(&mut app, 100.0, 0, MouseButton::Left);
    app.run_action("select.invert", Instant::now());
    assert_eq!(selected(&app), ["b", "c"]);
    press_key(&mut app, crate::input::Key::Escape, Mods::default());
    assert!(selected(&app).is_empty());
    run(&mut app, "view.checkboxes");
    frame(&mut app);
    click_line(&mut app, 15.0, 0, MouseButton::Left);
    click_line(&mut app, 15.0, 2, MouseButton::Left);
    assert_eq!(selected(&app), ["a", "c"]);
    click_line(&mut app, 15.0, 0, MouseButton::Left);
    assert_eq!(selected(&app), ["c"]);
    run(&mut app, "view.checkboxes");
    run(&mut app, "view.hover_select");
    app.drain_effects().for_each(drop);
    let now = Instant::now();
    app.on_event(&Event::MouseMove { x, y: line_y(&app, 1) }, now);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Timer(d) if d == Duration::from_millis(600))));
    app.on_event(&Event::Timer, now + Duration::from_millis(300));
    assert_eq!(selected(&app), ["c"]);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Timer(d) if d == Duration::from_millis(300))), "an early timer is armed again");
    app.on_event(&Event::Timer, now + Duration::from_millis(600));
    assert_eq!(selected(&app), ["b"]);
}

#[test]
fn a_middle_click_scrolls_with_the_mouse_until_the_next_click() {
    let mut app = app_at(r"C:\x");
    let items: Vec<String> = (0..300).map(|i| format!("f{i:03}")).collect();
    let items: Vec<(&str, u64, bool)> = items.iter().map(|n| (n.as_str(), 1, false)).collect();
    deliver(&mut app, &items);
    let (x, y) = (app.layout.cols[0].x + 100.0, line_y(&app, 3));
    click(&mut app, x, y, MouseButton::Middle);
    assert!(app.details.autoscroll.is_some() && app.cursor == CursorIcon::Scroll);
    app.on_event(&Event::MouseMove { x, y: y + 112.0 }, Instant::now());
    let mut g = Gfx::new(Mono, 1024);
    let t = Instant::now();
    app.frame(&mut g, t);
    assert!(app.frame(&mut g, t + Duration::from_millis(100)), "autoscrolling keeps frames coming");
    assert!(app.tab().scroll > 50.0, "{}", app.tab().scroll);
    click(&mut app, x, y, MouseButton::Left);
    assert!(app.details.autoscroll.is_none() && app.cursor == CursorIcon::Default);
    assert!(selected(&app).is_empty(), "the click that ends autoscrolling selects nothing");
}

#[test]
fn display_switches_hide_dotfiles_extensions_and_the_status_bar_and_split_the_count() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[(".env", 1, false), ("notes.txt", 1, false), ("src", 0, true)]);
    run(&mut app, "view.dotfiles");
    resort_now(&mut app);
    assert_eq!(names(&app), ["src", "notes.txt"]);
    run(&mut app, "view.system");
    resort_now(&mut app);
    assert!(app.tab().view_spec.show_system && app.tab().view_spec.hide_dotfiles);
    run(&mut app, "view.extensions");
    let v = app.tab().view.as_ref().unwrap();
    let shown: Vec<String> = v.rows().iter().map(|&i| app.shown_name(v.listing(), i).into_owned()).collect();
    assert_eq!(shown, ["src", "notes"]);
    let c = app.tab().view.as_ref().unwrap().shown_counts();
    assert_eq!((c.dirs, c.files), (1, 1));
    app.animations = false;
    run(&mut app, "view.status_bar");
    frame(&mut app);
    assert_eq!((app.layout.status.h, app.layout.list.bottom()), (0.0, 600.0));
    app.status_error("Something went wrong");
    frame(&mut app);
    assert!(app.layout.status.h > 0.0, "errors still show");
}

#[test]
fn unavailable_folders_explain_themselves_and_auto_sizes_measure_loaded_folders() {
    let mut app = app_at(r"C:\x");
    run(&mut app, "view.auto_sizes");
    let fx = deliver_with(&mut app, &[("src", 0, true), ("a.txt", 1, false)], None);
    assert!(fx.iter().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::DirSizes { items, .. }, .. } if items.len() == 1)));
    app.navigate(loc(r"C:\gone"), Instant::now());
    let fx = deliver_with(&mut app, &[], Some(FsError { kind: FsErrorKind::NotFound, code: 3 }));
    assert!(!fx.iter().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::DirSizes { .. }, .. })));
    assert_eq!(app.tab().status_text(), Some(if cfg!(windows) { "Path not found (0x00000003)" } else { "Path not found" }));
}

#[test]
fn hidden_statistics_columns_cancel_work_and_new_entries_do_not_recount_their_neighbors() {
    let mut app = app_at(r"C:\x");
    run(&mut app, "view.auto_sizes");
    let fx = deliver_with(&mut app, &[("old", 0, true)], None);
    let token = fx
        .iter()
        .find_map(|e| match e {
            Effect::Provider { req: ProviderRequest::DirSizes { cancel, .. }, .. } => Some(cancel.clone()),
            _ => None,
        })
        .unwrap();
    let gen = app.tab().gen;
    for c in [Column::Size, Column::Folders, Column::Files] {
        if app.tab().columns.shown(c) {
            app.toggle_column(c);
        }
    }
    assert!(!token.is_current(gen));
    assert!(!app.tab().sizing(0));
    app.drain_effects().for_each(drop);
    app.compute_dir_sizes();
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::DirSizes { .. }, .. })));
    app.tab_mut().view.as_mut().unwrap().set_dir_stats(0, crate::listing::DirStats { size: 42, ..Default::default() });
    app.toggle_column(Column::Size);
    app.drain_effects().for_each(drop);
    app.tab_mut().view.as_mut().unwrap().apply(&crate::listing::DirChange { label: crate::listing::Label::Keep, name: b"new".to_vec(), kind: crate::listing::ChangeKind::Added, meta: Some(Meta { attrs: attr::DIR, ..Default::default() }) });
    app.compute_dir_sizes();
    let wanted: Vec<_> = app
        .drain_effects()
        .filter_map(|e| match e {
            Effect::Provider { req: ProviderRequest::DirSizes { items, .. }, .. } => Some(items),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(wanted, [(1, b"new".to_vec())]);
    assert!(app.tab().sizing(1));
    assert_eq!(app.tab().view.as_ref().unwrap().listing().entries[0].size, 42);
}

#[test]
fn statistics_switches_compute_only_visible_requested_data_and_share_one_scan() {
    use crate::ui::settings::{index, SETTINGS};
    let ids = ["files.auto_sizes", "files.count_folders", "files.count_files"];
    let columns = [Column::Size, Column::Folders, Column::Files];
    for mask in 0..8 {
        let mut app = app_at(r"C:\x");
        for (k, id) in ids.iter().enumerate() {
            SETTINGS[index(id).unwrap()].set(&mut app, crate::ui::Value::Bool(mask & (1 << k) != 0));
        }
        let fx = deliver_with(&mut app, &[("src", 0, true)], None);
        assert_eq!(fx.iter().filter(|e| matches!(e, Effect::Provider { req: ProviderRequest::DirSizes { .. }, .. })).count(), usize::from(mask != 0));
        app.tab_mut().view.as_mut().unwrap().set_dir_stats(0, crate::listing::DirStats { size: 42, folders: 2, files: 3, partial: false });
        let arena = Bump::new();
        for (k, col) in columns.iter().enumerate() {
            let text = app.cell_text(&arena, app.tab().view.as_ref().unwrap().listing(), 0, *col);
            assert_eq!(!text.is_empty(), mask & (1 << k) != 0, "mask={mask}, column={col:?}");
        }
        for col in columns {
            if app.tab().columns.shown(col) {
                app.toggle_column(col);
            }
        }
        assert!(!app.folder_stats_visible());
    }
}

#[test]
fn checkbox_animation_starts_at_zero_and_finishes_once() {
    let now = Instant::now();
    let mut checks = Checks::default();
    checks.settle(vec![(1, false)], true, now);
    assert_eq!(checks.progress(1, now), 0.0);
    checks.settle(vec![(1, true)], true, now);
    let mut previous = 0.0;
    for ms in [20, 60, 100, 160, 300, 600] {
        let time = now + Duration::from_millis(ms);
        let progress = checks.progress(1, time);
        assert!(progress >= previous);
        previous = progress;
        checks.settle(vec![(1, true)], true, time);
    }
    assert_eq!(previous, 1.0);
    assert!(checks.fresh.is_empty());
}

#[test]
fn search_results_can_be_grouped_by_folder() {
    let mut app = app_at(r"C:\x");
    app.open_search();
    app.drain_effects().for_each(drop);
    run(&mut app, "search.group_folder");
    assert!(app.search.group_folder);
    let query = app.drain_effects().find_map(|e| if let Effect::Search(SearchRequest::Query { sort, .. }) = e { Some(sort) } else { None });
    assert_eq!(query.map(|s| s.key), Some(SearchKey::Folder));
    let menu = app.build_search_menu(false);
    assert!(commands(&menu).contains(&("Group by folder".to_owned(), true)));
    let menu = app.build_search_menu(true);
    assert!(commands(&menu).contains(&("Group by folder".to_owned(), true)));
}

#[test]
fn alternate_data_streams_show_only_after_the_toggle_which_relists_every_tab() {
    let mut l = Listing::default();
    l.push(b"a.txt", Meta::default());
    l.push(b"a.txt:meta", Meta { attrs: crate::listing::attr::STREAM, ..Default::default() });
    let shown = |v: &sort::ViewSpec| (0..2).filter(|&i| sort::visible(&l, i, v)).count();
    assert_eq!(shown(&sort::ViewSpec::default()), 1);
    assert_eq!(shown(&sort::ViewSpec { show_streams: true, ..Default::default() }), 2);
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("a.txt", 1, false)]);
    run(&mut app, "view.streams");
    assert!(app.prefs.show_streams && app.tab().view_spec.show_streams);
    let relisted = app.drain_effects().find_map(|e| match e {
        Effect::Provider { req: ProviderRequest::List { view, .. }, .. } => Some(view),
        _ => None,
    });
    assert!(relisted.is_some_and(|v| v.show_streams), "turning streams on lists the folder again with streams");
    run(&mut app, "view.streams");
    assert!(!app.tab().view_spec.show_streams);
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::List { .. }, .. })), "turning them off only filters");
}

#[test]
fn alternate_data_stream_rows_are_never_handed_to_file_operations() {
    let mut app = app_at(r"C:\a");
    run(&mut app, "view.streams");
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for (name, attrs) in [("a.txt", 0), ("a.txt:Zone.Identifier", crate::listing::attr::STREAM)] {
        let i = listing.push(name.as_bytes(), Meta { attrs, ..Default::default() });
        keys.push(listing.name(i));
    }
    let view = t.view_spec;
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    app.poll();
    frame(&mut app);
    app.drain_effects().for_each(drop);
    let v = app.tab_mut().view.as_mut().unwrap();
    v.clear_selection();
    v.set_selected(1, true);
    v.focus = Some(1);
    for id in ["item.trash", "item.delete", "file.copy", "file.cut", "file.rename"] {
        app.tab_mut().status = None;
        run(&mut app, id);
        assert!(!app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Op { .. }, .. } | Effect::SetClipboardFiles { .. })), "{id}");
        assert_eq!(app.tab().status_text(), Some("Alternate data streams are shown for viewing only"), "{id}");
    }
}

#[test]
fn folder_views_are_keyed_by_case_only_on_unix_paths() {
    let key = |s: &str| folder_key(&Location::parse(s).unwrap());
    assert_eq!(key(r"C:\Users\A"), key(r"c:\users\a"));
    assert_ne!(key("/home/A"), key("/home/a"));
    assert_eq!(key("/home/a"), key("/home/a"));
}

#[test]
fn saved_views_follow_none_this_folder_and_subfolders() {
    let now = Instant::now();
    let mut app = app_at(r"C:\p");
    assert_eq!(app.view_mode(), ViewMode::None);
    run(&mut app, "view.sort.size");
    app.navigate(loc(r"C:\q"), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Size, "without a saved view the change follows to other folders");
    assert!(app.persisted().folders.is_empty());

    app.navigate(loc(r"C:\p"), now);
    app.set_view_mode(ViewMode::Subfolders);
    run(&mut app, "view.sort.type");
    app.navigate(loc(r"C:\p\deep\er"), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Type, "subfolders use the saved view");
    assert_eq!(app.view_mode(), ViewMode::None, "the radio shows only the folder's own mode");
    run(&mut app, "view.sort.name");
    app.navigate(loc(r"C:\p"), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Name, "a change below updates the saved view");
    app.navigate(loc(r"C:\q"), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Size, "other folders keep the defaults");

    app.navigate(loc(r"C:\p\deep"), now);
    app.set_view_mode(ViewMode::Folder);
    run(&mut app, "view.sort.modified");
    app.navigate(loc(r"C:\p\deep\er"), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Name, "This folder does not reach its subfolders");

    app.navigate(loc(r"C:\p"), now);
    app.run_action("folder.cycle_view", now);
    assert_eq!(app.view_mode(), ViewMode::None);
    app.run_action("folder.cycle_view", now);
    assert_eq!(app.view_mode(), ViewMode::Folder);
    app.run_action("views.clear", now);
    assert!(app.persisted().folders.is_empty());
    assert_eq!(app.view_mode(), ViewMode::None);
}

#[test]
fn special_places_keep_their_own_view_without_asking() {
    let now = Instant::now();
    let mut app = app_at(r"C:\x");
    app.navigate(Location::computer(), now);
    run(&mut app, "view.sort.size");
    app.navigate(loc(r"C:\x"), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Name);
    app.navigate(Location::computer(), now);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Size);
}

#[test]
fn the_saved_view_menu_has_a_header_three_modes_and_set_as_default() {
    let mut app = app_at(r"C:\x");
    frame(&mut app);
    let r = app.layout.view;
    assert_eq!(app.hit(r.x + r.w / 2.0, r.y + r.h / 2.0), Hit::ViewMode);
    app.drain_effects().for_each(drop);
    app.view_mode_menu();
    let m = menu_of(&mut app);
    assert!(matches!(&m.menu[0], MenuItem::Header(h) if h == "Saved view settings"));
    assert_eq!(commands(&m.menu), [("None".to_owned(), true), ("This folder".to_owned(), false), ("This folder and subfolders".to_owned(), false), ("Set as default".to_owned(), false)]);
    app.on_event(&Event::MenuCommand(1), Instant::now());
    assert_eq!(app.view_mode(), ViewMode::Folder);
    assert_eq!(app.tip_text(Hit::ViewMode).unwrap().line, "View settings are saved for this folder.");
    app.view_mode_menu();
    let m = menu_of(&mut app);
    assert!(m.menu.iter().any(|i| matches!(i, MenuItem::Command { label, disabled: true, .. } if label == "Set as default")), "Set as default is off for This folder");
}

#[test]
fn new_columns_show_item_counts_usage_and_drive_space() {
    use crate::listing::{attr, DirStats, Listing};
    let mut app = app_at(r"C:\x");
    app.prefs.count_folders = true;
    app.prefs.count_files = true;
    let mut l = Listing::default();
    let d = l.push(b"dir", Meta { attrs: attr::DIR, ..Default::default() });
    let empty = l.push(b"none", Meta { attrs: attr::DIR, ..Default::default() });
    let f = l.push(b"f.txt", Meta { size: 250, ..Default::default() });
    l.set_stats(d, DirStats { size: 750, folders: 2, files: 10, partial: false });
    l.set_stats(empty, DirStats::default());
    l.volume = 10_000;
    let arena = Bump::new();
    let cell = |l: &Listing, i, c| app.cell_text(&arena, l, i, c).to_owned();
    assert_eq!([cell(&l, d, Column::Folders), cell(&l, empty, Column::Folders), cell(&l, f, Column::Folders)], ["2", "--", "--"]);
    assert_eq!([cell(&l, d, Column::Files), cell(&l, empty, Column::Files), cell(&l, f, Column::Files)], ["10", "--", "--"]);
    let only_files = l.push(b"docs", Meta { attrs: attr::DIR, ..Default::default() });
    l.set_stats(only_files, DirStats { size: 1, folders: 0, files: 3, partial: false });
    assert_eq!([cell(&l, only_files, Column::Folders), cell(&l, only_files, Column::Files)], ["--", "3"]);
    assert_eq!([Column::Folders, Column::Files].map(|c| c.title()), ["Folders", "Files"]);
    assert_eq!([Column::Folders, Column::Files].map(|c| c.field()), [Some(crate::sort::SortField::Folders), Some(crate::sort::SortField::Files)]);
    assert_eq!(cell(&l, f, Column::Volume), "2.5%");
    assert_eq!(cell(&l, f, Column::FolderUsage), "100.0%");
    let c = l.push(b"C:", Meta { attrs: attr::DIR | attr::VOLUME, size: 1000, ..Default::default() });
    l.push_drive_info(250, "NTFS");
    assert_eq!([cell(&l, c, Column::Percent), cell(&l, c, Column::FileSystem)], ["75.0%", "NTFS"]);
    assert!(!cell(&l, c, Column::Free).is_empty());
    assert_eq!(cell(&l, f, Column::Accessed), "", "no access time, no text");
}

#[test]
fn item_checkboxes_appear_only_on_selected_items_and_hovered_icons() {
    assert!(!crate::ui::details::shows_check(true, false, false));
    assert!(crate::ui::details::shows_check(true, true, false) && crate::ui::details::shows_check(true, false, true));
    assert!(!crate::ui::details::shows_check(false, true, true), "the setting turns them off");
    let mut a = crate::ui::harness::app(&["a.txt", "b.txt", "c.txt"]);
    a.prefs.checkboxes = true;
    let t0 = Instant::now();
    let mut g = Gfx::new(Mono, 1024);
    assert!(!a.frame(&mut g, t0));
    assert!(a.details.checks.seen.len() == 3 && a.details.checks.seen.iter().all(|s| !s.1), "no boxes while nothing is selected or hovered");
    a.toggle_row(0);
    assert!(a.frame(&mut g, t0 + Duration::from_millis(1)), "the box grows in over a few frames");
    assert!(a.details.checks.progress(a.tab().view.as_ref().unwrap().rows()[0], t0 + Duration::from_millis(2)) < 1.0);
    assert!(!a.frame(&mut g, t0 + Duration::from_millis(400)), "and then the list is idle again");
    let shown: Vec<bool> = a.details.checks.seen.iter().map(|s| s.1).collect();
    assert_eq!(shown, [true, false, false]);
    let icon = a.item_parts(a.row_rect(1).unwrap()).icon;
    a.on_event(&Event::MouseMove { x: icon.x + icon.w / 2.0, y: icon.y + icon.h / 2.0 }, t0);
    assert_eq!(a.details.checks.hover, Some(1));
    a.frame(&mut g, t0 + Duration::from_millis(500));
    assert_eq!(a.details.checks.seen.iter().filter(|s| s.1).count(), 2, "hovering the icon shows its box");
    let name = a.item_parts(a.row_rect(1).unwrap()).name;
    a.on_event(&Event::MouseMove { x: name.x + 20.0, y: name.y + name.h / 2.0 }, t0);
    assert_eq!(a.details.checks.hover, None, "the rest of the row does not");
    a.animations = false;
    a.toggle_row(2);
    assert!(!a.frame(&mut g, t0 + Duration::from_millis(600)), "with Animations off the box appears at once");
}

#[test]
fn a_selected_item_draws_its_box_instead_of_its_icon() {
    let mut a = crate::ui::harness::app(&["a.txt", "b.txt"]);
    a.prefs.checkboxes = true;
    a.animations = false;
    a.toggle_row(0);
    let mut g = Gfx::new(Mono, 1024);
    a.frame(&mut g, Instant::now());
    let glyphs_in = |g: &Gfx<Mono>, r: crate::render::Rect| g.dl.instances.iter().filter(|i| i.kind == crate::render::kind::GLYPH && r.contains(i.rect[0] + i.rect[2] / 2.0, i.rect[1] + i.rect[3] / 2.0)).count();
    let (boxed, plain) = (a.item_parts(a.row_rect(0).unwrap()).icon, a.item_parts(a.row_rect(1).unwrap()).icon);
    assert_eq!(glyphs_in(&g, boxed), 0, "no icon under the box");
    assert!(glyphs_in(&g, plain) > 0, "the other row keeps its icon");
}

#[test]
fn clicking_icons_of_several_items_keeps_each_selected() {
    let mut a = crate::ui::harness::app(&["a.txt", "b.txt", "c.txt"]);
    a.prefs.checkboxes = true;
    let mut g = Gfx::new(Mono, 1024);
    let t0 = Instant::now();
    a.frame(&mut g, t0);
    let click_icon = |a: &mut App, row: usize, at: Instant| {
        let icon = a.item_parts(a.row_rect(row).unwrap()).icon;
        let (x, y) = (icon.x + icon.w / 2.0, icon.y + icon.h / 2.0);
        a.on_event(&Event::MouseMove { x, y }, at);
        a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, at);
        a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, at);
    };
    click_icon(&mut a, 0, t0);
    a.frame(&mut g, t0 + Duration::from_millis(50));
    click_icon(&mut a, 1, t0 + Duration::from_millis(900));
    a.frame(&mut g, t0 + Duration::from_millis(950));
    click_icon(&mut a, 2, t0 + Duration::from_millis(1900));
    let v = a.tab().view.as_ref().unwrap();
    assert_eq!(v.selected_count(), 3, "each icon click adds its item");
    click_icon(&mut a, 1, t0 + Duration::from_millis(2900));
    let v = a.tab().view.as_ref().unwrap();
    assert!(v.is_selected(v.rows()[0]) && !v.is_selected(v.rows()[1]) && v.is_selected(v.rows()[2]), "a second click on a box clears only that item");
}

#[test]
fn the_sort_arrow_turns_over_on_a_new_direction_and_fades_in_on_a_new_column() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[("a.txt", 10, false)]);
    frame(&mut app);
    let turn = crate::ui::address::TURN;
    let from = if app.tab().view_spec.sort.descending { 90.0 } else { -90.0 };
    app.tab_mut().view_spec.sort.descending ^= true;
    let t = Instant::now();
    assert!(app.frame(&mut Gfx::new(Mono, 1024), t));
    let mid = app.tab().motion.sort_turn.value(t + std::time::Duration::from_millis(50), turn);
    assert!(mid.abs() < 90.0 && mid != 0.0, "{mid}");
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(400));
    assert_eq!(app.tab().motion.sort_turn.value(t + std::time::Duration::from_millis(400), turn), -from);
    app.tab_mut().view_spec.sort.field = crate::sort::SortField::Size;
    let t = t + std::time::Duration::from_millis(500);
    app.frame(&mut Gfx::new(Mono, 1024), t);
    assert!(app.tab().motion.sort_born.is_some(), "a new sort column fades its arrow in");
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(400));
    assert!(app.tab().motion.sort_born.is_none());
    app.animations = false;
    app.tab_mut().view_spec.sort.descending ^= true;
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(410));
    assert_eq!(app.tab().motion.sort_turn.value(t + std::time::Duration::from_millis(410), turn), from, "without Animations it flips at once");
}

#[test]
fn a_narrow_pane_scrolls_the_columns_sideways_instead_of_squeezing_them() {
    let mut app = App::new(Persisted { path: loc(r"C:\x"), ..Default::default() }, Vec::new(), 0, false, 1.0, (560, 600), Instant::now());
    app.animations = false;
    let mut cols = app.tab().columns;
    cols.toggle(Column::Created);
    app.tab_mut().columns = cols;
    deliver(&mut app, &[("a.txt", 10, false), ("b.txt", 10, false)]);
    frame(&mut app);
    let (list, last) = (app.layout.list, *app.layout.cols.last().unwrap());
    for (&c, r) in app.layout.columns.iter().zip(&app.layout.cols).skip(1) {
        assert_eq!(r.w, cols.width(c), "{c:?} keeps its width");
    }
    assert_eq!(app.layout.cols[0].w, crate::ui::NAME_MIN_W, "a filling Name shrinks only to its minimum");
    assert!(last.right() > list.right() + 50.0, "the table runs past the pane edge");
    let (bar, thumb) = (app.layout.htrack, app.layout.hthumb);
    assert!(bar.h > 0.0 && thumb.w > 0.0 && thumb.w < bar.w, "a horizontal scroll bar shows: {bar:?} {thumb:?}");
    assert_eq!(list.bottom(), bar.y, "the bar sits under the rows");
    let over = last.right() - list.right();
    let y0 = app.tab().scroll;
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    frame(&mut app);
    assert_eq!((app.tab().scroll_x, app.layout.cols[0].x), (0.0, list.x), "a plain wheel does not scroll sideways");
    app.tab_mut().scroll = y0;
    app.tab_mut().scroll_target = y0;
    app.mods.shift = true;
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    app.mods.shift = false;
    frame(&mut app);
    let sx = app.tab().scroll_x;
    assert!(sx > 0.0 && app.tab().scroll_target == y0, "Shift+wheel scrolls sideways only: {sx}");
    assert_eq!(app.layout.cols[0].x, list.x - sx, "the header moves");
    assert_eq!(app.row_rect(0).unwrap().x, list.x - sx, "the rows move with it");
    let y = header_y(&app);
    assert_eq!(app.hit(list.x - 2.0, y), Hit::HeaderEmpty, "a column scrolled out of sight takes no clicks");
    app.on_event(&Event::Wheel { dx: 50.0, dy: 0.0 }, Instant::now());
    frame(&mut app);
    assert!(app.tab().scroll_x > sx, "a sideways wheel scrolls too");
    let th = app.layout.hthumb;
    let (tx, ty) = (th.x + th.w / 2.0, th.y + th.h / 2.0);
    assert_eq!(app.hit(tx, ty), Hit::HThumb);
    app.on_event(&Event::MouseDown { x: tx, y: ty, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseMove { x: tx + 1000.0, y: ty }, Instant::now());
    app.on_event(&Event::MouseUp { x: tx + 1000.0, y: ty, button: MouseButton::Left }, Instant::now());
    frame(&mut app);
    assert_eq!(app.tab().scroll_x, over, "dragging the thumb to the end shows the last column");
    assert_eq!(app.layout.cols.last().unwrap().right(), list.right());
    let th = app.layout.hthumb;
    let tx = app.layout.htrack.x + 2.0;
    click(&mut app, tx, th.y + 1.0, MouseButton::Left);
    frame(&mut app);
    assert_eq!(app.tab().scroll_x, (over - list.w).max(0.0).round(), "a click on the track left of the thumb pages back");
    app.mods.shift = true;
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    app.mods.shift = false;
    app.on_event(&Event::Resized { width: 1600, height: 600 }, Instant::now());
    frame(&mut app);
    assert_eq!((app.tab().scroll_x, app.layout.hthumb.w), (0.0, 0.0), "a wide enough window needs no scrolling");
    assert_near(app.layout.cols.last().unwrap().right(), app.layout.list.right(), "Name fills the pane again");
}

#[test]
fn another_folder_starts_scrolled_to_the_name_column() {
    let mut app = App::new(Persisted { path: loc(r"C:\x"), ..Default::default() }, Vec::new(), 0, false, 1.0, (560, 600), Instant::now());
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    app.mods.shift = true;
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    app.mods.shift = false;
    frame(&mut app);
    let sx = app.tab().scroll_x;
    assert!(sx > 0.0);
    let k = app.tabs.cur;
    app.reload(k, Instant::now());
    deliver(&mut app, &[("a.txt", 11, false)]);
    assert_eq!(app.tab().scroll_x, sx, "a refresh keeps the sideways scroll");
    app.navigate(loc(r"C:\y"), Instant::now());
    deliver(&mut app, &[("c.txt", 10, false)]);
    assert_eq!(app.tab().scroll_x, 0.0);
    assert_eq!(app.layout.cols[0].x, app.layout.list.x);
}

fn header_y(app: &App) -> f32 {
    app.layout.header.y + app.layout.header.h / 2.0
}

fn col_rect(app: &App, c: Column) -> Rect {
    app.layout.cols[app.layout.columns.iter().position(|&x| x == c).unwrap()]
}

fn drag_edge(app: &mut App, x: f32, dx: f32) {
    let y = header_y(app);
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseMove { x: x + dx, y }, Instant::now());
    app.on_event(&Event::MouseUp { x: x + dx, y, button: MouseButton::Left }, Instant::now());
    frame(app);
}

fn double_click_edge(app: &mut App, x: f32) {
    let y = header_y(app);
    for clicks in [1, 2] {
        app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks }, Instant::now());
        app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, Instant::now());
    }
    frame(app);
}

fn assert_near(got: f32, want: f32, what: &str) {
    assert!((got - want).abs() <= 1.0, "{what}: {got} instead of {want}");
}

#[test]
fn dragging_a_column_edge_sizes_the_column_on_its_left_and_the_edge_follows_the_pointer() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    let (before, list) = (app.layout.cols.clone(), app.layout.list);
    let (ty, modified) = (col_rect(&app, Column::Type), col_rect(&app, Column::Modified));
    assert_eq!(app.hit(ty.right(), header_y(&app)), Hit::ColSep(1), "the edge between Type and Date modified is the right edge of Type");
    drag_edge(&mut app, ty.right(), -30.0);
    assert_near(col_rect(&app, Column::Type).w, ty.w - 30.0, "Type shrinks");
    assert_near(col_rect(&app, Column::Modified).x, modified.x - 30.0, "Date modified follows the edge");
    assert_eq!(col_rect(&app, Column::Modified).w, modified.w, "Date modified keeps its width");
    assert_eq!(app.layout.cols[0], before[0], "Name stays where it was");
    assert_near(app.layout.cols.last().unwrap().right(), before.last().unwrap().right() - 30.0, "the freed room opens after the last column, as in Explorer");
    app.on_event(&Event::Resized { width: 1300, height: 600 }, Instant::now());
    frame(&mut app);
    assert_eq!(app.layout.cols[0].w, before[0].w, "once the user sizes columns, a wider window leaves Name alone");
    assert!(app.layout.cols.last().unwrap().right() < app.layout.list.right() - 100.0);
    let mut app = app_at(r"C:\x");
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    drag_edge(&mut app, ty.right(), 30.0);
    assert_near(col_rect(&app, Column::Type).w, ty.w + 30.0, "Type grows");
    assert_near(col_rect(&app, Column::Modified).x, modified.x + 30.0, "the edge follows the pointer even when the pane is full");
    assert_eq!(col_rect(&app, Column::Modified).w, modified.w, "the column right of the edge keeps its width");
    assert_eq!(app.layout.cols[0].w, before[0].w, "Name keeps its width");
    assert_near(app.layout.cols.last().unwrap().right(), list.right() + 30.0, "the table grows past the pane edge as in Explorer");
    assert!(app.layout.hthumb.w > 0.0, "and scrolls sideways");
}

#[test]
fn name_fills_the_pane_until_an_edge_is_dragged() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    let name = app.layout.cols[0];
    assert_near(app.layout.cols.last().unwrap().right(), app.layout.list.right(), "Name takes the room the other columns leave");
    let ty = col_rect(&app, Column::Type);
    let y = header_y(&app);
    click(&mut app, ty.right(), y, MouseButton::Left);
    assert_eq!(app.tab().columns.width(Column::Name), 0.0, "a click on an edge without moving sizes nothing");
    double_click_edge(&mut app, ty.right());
    assert_eq!(app.tab().columns.width(Column::Name), 0.0, "fitting another column leaves Name filling the pane");
    assert_ne!(app.tab().columns.width(Column::Type), ty.w, "Type was fitted");
    run(&mut app, "view.columns.fit");
    frame(&mut app);
    assert_eq!(app.tab().columns.width(Column::Name), 0.0, "Size All Columns To Fit leaves a filling Name filling");
    let (y, ty) = (header_y(&app), col_rect(&app, Column::Type));
    click(&mut app, ty.right(), y, MouseButton::Right);
    let menu = menu_of(&mut app);
    assert_eq!(commands(&menu.menu)[..4].iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["Shift Column Left", "Shift Column Right", "Size Column To Fit", "Close Column"], "a right click on an edge offers the column on its left");
    app.on_event(&Event::MenuCommand(3), Instant::now());
    frame(&mut app);
    assert!(!app.columns().contains(&Column::Type) && app.columns().contains(&Column::Modified), "{:?}", app.columns());
    assert_eq!(app.tab().columns.width(Column::Name), 0.0);
    app.on_event(&Event::Resized { width: 1300, height: 600 }, Instant::now());
    frame(&mut app);
    assert!(app.layout.cols[0].w > name.w, "a wider window widens Name");
    assert_near(app.layout.cols.last().unwrap().right(), app.layout.list.right(), "the table still ends at the pane edge");
}

#[test]
fn double_clicking_the_edge_after_name_fits_name_to_its_longest_name() {
    let mut app = App::new(Persisted { path: loc(r"C:\x"), ..Default::default() }, Vec::new(), 0, false, 1.0, (1600, 600), Instant::now());
    app.animations = false;
    let long = "a-rather-long-file-name-to-fit.txt";
    deliver(&mut app, &[(long, 1, false), ("b.txt", 1, false)]);
    let auto = app.layout.cols[0];
    assert_eq!(app.hit(auto.right(), header_y(&app)), Hit::ColSep(0));
    double_click_edge(&mut app, auto.right());
    let fitted = app.layout.cols[0];
    assert!(fitted.w < auto.w, "{} {}", fitted.w, auto.w);
    let p = app.item_parts(app.row_rect(0).unwrap());
    let need = Gfx::new(Mono, 1024).measure(long, app.content_font(13.0));
    assert!(need <= p.name.w && p.name.w < need + 2.0, "the longest name just fits: {need} in {}", p.name.w);
    assert_eq!(app.layout.cols[1].x, fitted.right(), "the next column starts right after Name");
    assert!(app.layout.cols.last().unwrap().right() < app.layout.list.right() - 100.0, "the rest of the pane stays empty");
    drag_edge(&mut app, fitted.right(), 50.0);
    assert_eq!(app.layout.cols[0].w, fitted.w + 50.0, "the edge after Name sizes Name");
    run(&mut app, "view.columns.fit");
    frame(&mut app);
    assert_eq!(app.layout.cols[0].w, fitted.w, "a sized Name is fitted with the others");
    let y = header_y(&app);
    click(&mut app, fitted.x + 20.0, y, MouseButton::Right);
    let menu = menu_of(&mut app);
    let disabled: Vec<bool> = menu.menu.iter().filter_map(|m| if let MenuItem::Command { disabled, .. } = m { Some(*disabled) } else { None }).collect();
    assert!(!disabled[5], "Restore Default Columns brings back the filling Name");
    app.on_event(&Event::MenuCommand(5), Instant::now());
    frame(&mut app);
    assert_eq!(app.tab().columns.width(Column::Name), 0.0);
    assert_eq!(app.layout.cols[0].w, auto.w);
}

#[test]
fn a_sized_name_is_saved_and_older_views_keep_name_filling() {
    let mut c = Columns::default();
    assert_eq!(c.sanitized().width(Column::Name), 0.0, "views saved before Name could be sized keep it filling");
    c.set_width(Column::Name, 1200.0);
    assert!(!c.is_default());
    assert_eq!(c.sanitized().width(Column::Name), 1200.0, "Name may be wider than the other columns");
    assert_eq!(c.restored().width(Column::Name), 0.0);
    for bad in [f32::NAN, f32::INFINITY, -5.0, 10.0, 1.0e6] {
        c.set_width(Column::Name, bad);
        assert_eq!(c.sanitized().width(Column::Name), 0.0, "{bad}");
    }
}

fn sized_name_app() -> App {
    let mut app = App::new(Persisted { path: loc(r"C:\x"), ..Default::default() }, Vec::new(), 0, false, 1.0, (1600, 600), Instant::now());
    app.animations = false;
    deliver(&mut app, &[("a.txt", 1, false), ("b.txt", 1, false)]);
    let edge = app.layout.cols[0].right();
    double_click_edge(&mut app, edge);
    assert!(app.layout.cols.last().unwrap().right() < app.layout.list.right() - 100.0, "the table leaves room on the right");
    app
}

#[test]
fn a_right_click_on_the_header_after_the_last_column_offers_the_header_menu() {
    let mut app = sized_name_app();
    let (last, y) = (*app.layout.cols.last().unwrap(), header_y(&app));
    let x = last.right() + 50.0;
    assert_eq!(app.hit(x, y), Hit::HeaderEmpty);
    click(&mut app, x, y, MouseButton::Right);
    let labels: Vec<String> = commands(&menu_of(&mut app).menu).into_iter().map(|c| c.0).collect();
    assert_eq!(labels[..2], ["Size All Columns To Fit", "Restore Default Columns"], "the menu has no column of its own: {labels:?}");
    assert!(labels.iter().any(|l| l == "Date Created") && !labels.iter().any(|l| l == "Close Column"));
    click(&mut app, x, y, MouseButton::Left);
    assert_eq!(app.columns(), [Column::Name, Column::Type, Column::Modified, Column::Folders, Column::Files, Column::Size], "a left click there changes nothing");
    let ty = col_rect(&app, Column::Type);
    click(&mut app, ty.x + 20.0, y, MouseButton::Right);
    assert_eq!(commands(&menu_of(&mut app).menu)[0].0, "Shift Column Left", "a column header still offers its own commands");
}

#[test]
fn rows_light_up_only_under_the_columns_when_the_table_ends_early() {
    let mut app = sized_name_app();
    let (last, list) = (*app.layout.cols.last().unwrap(), app.layout.list);
    let row = app.row_rect(0).unwrap();
    assert_eq!((row.x, row.right()), (list.x, last.right()), "the row ends with the last column");
    let y = line_y(&app, 0);
    assert_eq!(app.hit(last.right() - 5.0, y), Hit::Row(0));
    assert_eq!(app.hit(last.right() + 50.0, y), Hit::ListEmpty, "the room after the table is empty space");
    click_line(&mut app, 20.0, 0, MouseButton::Left);
    assert_eq!(selected(&app), ["a.txt"]);
    click(&mut app, last.right() + 50.0, y, MouseButton::Left);
    assert!(selected(&app).is_empty(), "a click past the table clears the selection as on empty space");
    let mut full = app_at(r"C:\x");
    full.animations = false;
    deliver(&mut full, &[("a.txt", 1, false)]);
    let (row, list) = (full.row_rect(0).unwrap(), full.layout.list);
    assert_eq!((row.x, row.w), (list.x, list.w), "with Name filling the pane the row spans the pane");
    assert_eq!(full.hit(list.right() - 2.0, line_y(&full, 0)), Hit::Row(0));
}

#[test]
fn always_fit_keeps_a_sized_name_while_folders_load() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    let edge = app.layout.cols[0].right();
    drag_edge(&mut app, edge, -100.0);
    let sized = app.tab().columns.width(Column::Name);
    assert!(sized > 0.0);
    run(&mut app, "view.columns.autofit");
    frame(&mut app);
    assert_eq!(app.tab().columns.width(Column::Name), sized, "turning Always Fit on leaves Name alone");
    let ty = app.tab().columns.width(Column::Type);
    deliver(&mut app, &[("a-much-longer-name-than-before.someverylongext", 10, false)]);
    frame(&mut app);
    assert_eq!(app.tab().columns.width(Column::Name), sized, "a loaded folder does not refit the width the user gave Name");
    assert_ne!(app.tab().columns.width(Column::Type), ty, "the other columns follow the folder");
    run(&mut app, "view.columns.fit");
    frame(&mut app);
    assert_ne!(app.tab().columns.width(Column::Name), sized, "Size All Columns To Fit still fits a sized Name");
}

#[test]
fn a_narrow_window_keeps_a_sized_name_and_scrolls_the_table() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    let edge = app.layout.cols[0].right();
    drag_edge(&mut app, edge, -40.0);
    let sized = app.tab().columns.width(Column::Name);
    assert!(sized > 0.0);
    app.on_event(&Event::Resized { width: 560, height: 600 }, Instant::now());
    frame(&mut app);
    let (list, last) = (app.layout.list, *app.layout.cols.last().unwrap());
    assert_eq!(app.layout.cols[0].w, sized, "a narrow window does not squeeze the width the user gave Name");
    assert!(last.right() > list.right() && app.layout.hthumb.w > 0.0, "the rest of the table is reached by scrolling");
    app.on_event(&Event::Resized { width: 1000, height: 600 }, Instant::now());
    frame(&mut app);
    assert_eq!(app.tab().columns.width(Column::Name), sized, "the narrow window did not change the saved width");
    assert_eq!(app.layout.cols[0].w, sized);
}

#[test]
fn a_shown_or_hidden_column_resizes_smoothly_and_its_neighbours_slide() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[("a.txt", 10, false)]);
    frame(&mut app);
    let width = |app: &App| app.layout.columns.iter().position(|&c| c == Column::Created).map_or(0.0, |k| app.layout.cols[k].w);
    let toggle = |app: &mut App| {
        let mut cols = app.tab().columns;
        cols.toggle(Column::Created);
        app.tab_mut().columns = cols;
    };
    toggle(&mut app);
    let t = Instant::now();
    app.frame(&mut Gfx::new(Mono, 1024), t);
    assert_eq!(width(&app), 0.0, "it starts closed");
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(50));
    let mid = width(&app);
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(400));
    let full = width(&app);
    assert!(mid > 0.0 && mid < full, "{mid} {full}");
    toggle(&mut app);
    let t = t + std::time::Duration::from_millis(400);
    app.frame(&mut Gfx::new(Mono, 1024), t);
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(50));
    let closing = width(&app);
    assert!(closing > 0.0 && closing < full, "{closing}");
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(400));
    assert!(!app.layout.columns.contains(&Column::Created));
    app.animations = false;
    toggle(&mut app);
    app.frame(&mut Gfx::new(Mono, 1024), t + std::time::Duration::from_millis(410));
    assert_eq!(width(&app), full, "without Animations the column is there at once");
}

#[test]
fn a_selected_tile_keeps_its_picture_and_shows_its_box_in_the_corner() {
    let mut a = crate::ui::harness::app(&["a.jpg", "b.jpg"]);
    a.prefs.checkboxes = true;
    a.animations = false;
    a.run_action("view.layout.grid", Instant::now());
    a.toggle_row(0);
    let mut g = Gfx::new(Mono, 1024);
    a.frame(&mut g, Instant::now());
    let glyphs_in = |g: &Gfx<Mono>, r: crate::render::Rect| g.dl.instances.iter().filter(|i| i.kind == crate::render::kind::GLYPH && r.contains(i.rect[0] + i.rect[2] / 2.0, i.rect[1] + i.rect[3] / 2.0)).count();
    let p = a.item_parts(a.row_rect(0).unwrap());
    assert!(glyphs_in(&g, p.icon) > 0, "the picture or icon of a selected tile stays visible");
    assert!(p.check.x < p.icon.x && p.check.y < p.icon.y && p.body.contains(p.check.x, p.check.y), "the box sits in the tile's corner, off the picture's centre");
    let other = a.item_parts(a.row_rect(1).unwrap());
    a.on_event(&Event::MouseMove { x: other.name.x + 4.0, y: other.name.y + 4.0 }, Instant::now());
    assert_eq!(a.details.checks.hover, Some(1), "hovering a tile shows its box");
}

#[test]
fn the_type_funnel_lights_on_hover_and_opens_its_menu_under_itself_right_aligned() {
    let mut a = crate::ui::harness::app(&["a.txt", "b.jpg"]);
    let k = a.layout.columns.iter().position(|&c| c == Column::Type).expect("a Type column");
    let f = a.funnel_rect(a.layout.cols[k]);
    let (x, y) = (f.x + f.w / 2.0, f.y + f.h / 2.0);
    a.on_event(&Event::MouseMove { x, y }, Instant::now());
    assert_eq!(a.head_hot, Some((k, true)));
    let mut g = Gfx::new(Mono, 1024);
    let t0 = Instant::now();
    assert!(a.frame(&mut g, t0), "the funnel's hover fades in");
    assert!(!a.frame(&mut g, t0 + Duration::from_millis(300)));
    assert_eq!(a.head_glow.alpha((a.tabs.panels.here, k, true), t0 + Duration::from_millis(300)), 1.0);
    let x0 = a.layout.cols[k].x + 6.0;
    a.on_event(&Event::MouseMove { x: x0, y }, Instant::now());
    assert_eq!(a.head_hot, Some((k, false)), "the rest of the header lights as a column, not the funnel");
    a.on_event(&Event::MouseMove { x, y }, Instant::now());
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, Instant::now());
    let m = a.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m) } else { None }).expect("the types menu opens");
    assert_eq!((m.x, m.y), (f.x, f.bottom()));
    a.on_event(&Event::ShowMenu { items: m.menu, x: m.x, y: m.y, launches: Vec::new(), kind: m.kind, shell: Vec::new(), pending: false }, Instant::now());
    a.frame(&mut g, Instant::now());
    let panel = a.menu_panels()[0];
    assert!((panel.right() - f.right()).abs() <= 1.0, "{panel:?} {f:?}");
}

#[test]
fn chrome_hovers_fade_in_and_out_and_snap_without_animations() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    let mut g = Gfx::new(Mono, 1024);
    let t0 = Instant::now();
    a.frame(&mut g, t0);
    let r = a.layout.new_tab;
    a.on_event(&Event::MouseMove { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }, t0);
    assert!(a.frame(&mut g, t0 + Duration::from_millis(1)));
    assert!(a.frame(&mut g, t0 + Duration::from_millis(40)));
    let mid = a.lit(Hit::NewTab);
    assert!(mid > 0.0 && mid < 1.0, "{mid}");
    assert!(matches!(a.button(Hit::NewTab, false, true), crate::ui::widgets::Button::Glow(_)));
    assert!(!a.frame(&mut g, t0 + Duration::from_millis(200)));
    assert_eq!(a.lit(Hit::NewTab), 1.0);
    a.on_event(&Event::MouseMove { x: 5.0, y: 500.0 }, t0 + Duration::from_millis(200));
    assert!(a.frame(&mut g, t0 + Duration::from_millis(201)), "and fades out");
    assert!(a.frame(&mut g, t0 + Duration::from_millis(240)));
    let out = a.lit(Hit::NewTab);
    assert!(out > 0.0 && out < 1.0);
    a.animations = false;
    a.on_event(&Event::MouseMove { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }, t0 + Duration::from_millis(300));
    assert!(!a.frame(&mut g, t0 + Duration::from_millis(301)));
    assert_eq!(a.lit(Hit::NewTab), 1.0, "without Animations the hover is there at once");
}

#[test]
fn folder_cells_spin_while_their_sizes_load_and_settle_when_they_arrive() {
    let mut app = app_at(r"C:\x");
    run(&mut app, "view.auto_sizes");
    let fx = deliver_with(&mut app, &[("src", 0, true), ("a.txt", 1, false)], None);
    assert!(fx.iter().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::DirSizes { .. }, .. })));
    let src = app.tab().view.as_ref().unwrap().rows()[0];
    assert!(app.tab().sizing(src));
    let mut g = Gfx::new(Mono, 1024);
    let row = app.row_rect(0).unwrap();
    let dots = |g: &Gfx<Mono>| g.dl.instances.iter().filter(|i| i.rect[1] >= row.y && i.rect[1] + i.rect[3] <= row.bottom() && i.rect[2] < 3.0 && i.rect[2] == i.rect[3]).count();
    assert!(app.frame(&mut g, Instant::now()), "a spinning cell asks for the next frame");
    let spinning = dots(&g);
    assert!(spinning >= 10, "the loading folder cells draw a spinner");
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(ProviderEvent::DirSize { tab, gen, idx: src, stats: crate::listing::DirStats { size: 4096, folders: 2, files: 3, partial: false } }, Instant::now());
    assert!(!app.tab().sizing(src));
    app.frame(&mut g, Instant::now());
    assert!(dots(&g) + 10 <= spinning, "known sizes replace the spinner");
}

#[test]
fn shortcuts_and_internet_links_hide_their_extension_like_explorer() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[("Docs.lnk", 1, false), ("Site.URL", 1, false), ("notes.txt", 1, false), ("folder.lnk", 0, true)]);
    let shown = |app: &App| {
        let v = app.tab().view.as_ref().unwrap();
        let mut s: Vec<String> = v.rows().iter().map(|&i| app.shown_name(v.listing(), i).into_owned()).collect();
        s.sort();
        s
    };
    assert_eq!(shown(&app), ["Docs", "Site", "folder.lnk", "notes.txt"]);
    app.caps.unix_paths = true;
    assert_eq!(shown(&app), ["Docs.lnk", "Site.URL", "folder.lnk", "notes.txt"], "Linux has no NeverShowExt");
}

#[test]
fn file_types_the_registry_marks_never_show_ext_hide_their_extension() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[("Docs.lnk", 1, false), ("Old.PIF", 1, false), ("notes.txt", 1, false)]);
    app.set_places(std::sync::Arc::new(crate::ui::Places { never_shown: vec!["lnk".into(), "pif".into()], ..Default::default() }));
    let shown = |app: &App| {
        let v = app.tab().view.as_ref().unwrap();
        let mut s: Vec<String> = v.rows().iter().map(|&i| app.shown_name(v.listing(), i).into_owned()).collect();
        s.sort();
        s
    };
    assert_eq!(shown(&app), ["Docs", "Old", "notes.txt"]);
    app.set_places(std::sync::Arc::new(crate::ui::Places { never_shown: vec!["pif".into()], ..Default::default() }));
    assert_eq!(shown(&app), ["Docs.lnk", "Old", "notes.txt"], "a shortcut type without the flag shows its extension");
    app.caps.unix_paths = true;
    assert_eq!(shown(&app), ["Docs.lnk", "Old.PIF", "notes.txt"], "Linux keeps every extension");
}

#[test]
fn the_attributes_column_spells_explorer_letters_and_only_windows_offers_it() {
    let mut app = app_at(r"C:\x");
    let mut l = Listing::default();
    let plain = l.push(b"a.txt", Meta { attrs: attr::ARCHIVE_MARK, ..Default::default() });
    let all = l.push(b"b.txt", Meta { attrs: attr::READONLY | attr::HIDDEN | attr::SYSTEM | attr::ARCHIVE_MARK | attr::COMPRESSED | attr::ENCRYPTED | attr::LINK, ..Default::default() });
    let none = l.push(b"c", Meta { attrs: attr::DIR, ..Default::default() });
    let arena = Bump::new();
    let cell = |app: &App, i| app.cell_text(&arena, &l, i, Column::Attributes).to_owned();
    assert_eq!([cell(&app, plain), cell(&app, all), cell(&app, none)], ["A", "RHSACE", ""]);
    assert_eq!(Column::Attributes.title(), "Attributes");
    assert_eq!(Column::Attributes.field(), Some(SortField::Attributes), "a click on its header sorts by it");
    assert!(!app.tab().columns.shown(Column::Attributes), "hidden until chosen, as in Explorer");
    assert!(crate::ui::PORTABLE_COLUMNS.iter().all(|column| !app.column_kinds().contains(column)));
    app.set_metadata_ads(true);
    let windows: Vec<Column> = app.column_kinds().to_vec();
    assert_eq!(windows.iter().copied().filter(|&c| c != Column::Attributes && !crate::ui::SHELL_COLUMNS.contains(&c)).collect::<Vec<_>>(), crate::ui::COLUMNS, "Windows adds Attributes and the shell property columns to the usual columns");
    assert!(windows.contains(&Column::Attributes));
    app.caps.unix_paths = true;
    assert!(!app.column_kinds().contains(&Column::Attributes));
    app.caps.unix_paths = false;
    app.tab_mut().columns.toggle(Column::Attributes);
    assert!(app.columns().contains(&Column::Attributes));
}

#[test]
fn compressed_and_encrypted_names_take_explorer_colours() {
    for t in [crate::theme::LIGHT, crate::theme::DARK, crate::theme::derive(crate::render::Color::rgb(0x2E2812))] {
        assert_eq!(t.name_ink(0), t.text);
        assert_eq!(t.name_ink(attr::COMPRESSED), t.compressed);
        assert_eq!(t.name_ink(attr::ENCRYPTED | attr::COMPRESSED), t.encrypted, "an encrypted file cannot be compressed, encryption wins");
        assert!(crate::theme::contrast(t.compressed, t.bg) >= crate::theme::MIN_TEXT_CONTRAST && crate::theme::contrast(t.encrypted, t.bg) >= crate::theme::MIN_TEXT_CONTRAST);
    }
    assert_eq!(crate::ui::properties::attributes_text(attr::READONLY | attr::COMPRESSED | attr::ENCRYPTED), "Read-only, Compressed, Encrypted");
}

#[test]
fn a_group_header_click_selects_the_group_and_only_the_chevron_folds_it() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[("apple.txt", 10, false), ("apricot.txt", 10, false), ("banana.txt", 10, false)]);
    app.drain_effects().for_each(drop);
    app.run_action("view.group.name", Instant::now());
    resort_now(&mut app);
    frame(&mut app);
    let f = app.flow();
    let n = (0..app.tab().view.as_ref().unwrap().lines()).find(|&n| matches!(app.tab().view.as_ref().unwrap().line(n), Some(crate::view::Line::Header(0)))).unwrap();
    let r = app.line_rect(&f, n);
    let press = |app: &mut App, x: f32| {
        app.on_event(&Event::MouseDown { x, y: r.y + r.h / 2.0, button: MouseButton::Left, clicks: 1 }, Instant::now());
        app.on_event(&Event::MouseUp { x, y: r.y + r.h / 2.0, button: MouseButton::Left }, Instant::now());
    };
    press(&mut app, r.x + r.w / 2.0);
    let v = app.tab().view.as_ref().unwrap();
    assert_eq!(v.selected_count(), v.groups()[0].count as usize, "a click on the header selects the group");
    assert!(!v.groups()[0].collapsed);
    let chevron = r.x + app.cs(26.0) / 2.0;
    press(&mut app, chevron);
    assert!(app.tab().view.as_ref().unwrap().groups()[0].collapsed, "the chevron folds the group");
    assert_eq!(app.tab().view.as_ref().unwrap().selected_count(), 0, "the hidden rows drop out of the selection");
    press(&mut app, chevron);
    assert!(!app.tab().view.as_ref().unwrap().groups()[0].collapsed, "the chevron unfolds it again");
    press(&mut app, r.x + r.w / 2.0);
    assert_eq!(app.tab().view.as_ref().unwrap().selected_count(), app.tab().view.as_ref().unwrap().groups()[0].count as usize, "the header selects again");
}

#[test]
fn a_group_header_click_focuses_files_of_that_group_whatever_order_they_arrived_in() {
    let mut app = app_at(r"C:\x");
    deliver(&mut app, &[("kiwi.txt", 10, false), ("zebra.txt", 10, false), ("banana.txt", 10, false), ("apple.txt", 10, false)]);
    app.drain_effects().for_each(drop);
    app.run_action("view.group.name", Instant::now());
    resort_now(&mut app);
    frame(&mut app);
    let header = |app: &App, g: usize| {
        let v = app.tab().view.as_ref().unwrap();
        let n = (0..v.lines()).find(|&n| matches!(v.line(n), Some(crate::view::Line::Header(h)) if h == g)).unwrap();
        app.line_rect(&app.flow(), n)
    };
    let press = |app: &mut App, r: Rect| {
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
        app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, Instant::now());
    };
    let named = |app: &App, i: Option<u32>| i.map(|i| String::from_utf8_lossy(app.tab().view.as_ref().unwrap().listing().name(i)).into_owned());
    let r = header(&app, 0);
    press(&mut app, r);
    let v = app.tab().view.as_ref().unwrap();
    let (focus, anchor) = (named(&app, v.focus), named(&app, v.anchor));
    assert_eq!((anchor.as_deref(), focus.as_deref()), (Some("apple.txt"), Some("banana.txt")), "the anchor and focus sit on the first and last file of the group");
    assert_eq!(v.selected_count(), 2);
    let r = header(&app, 1);
    press(&mut app, r);
    let v = app.tab().view.as_ref().unwrap();
    assert_eq!(v.selected_count(), 1, "a plain click on another header replaces the selection");
    assert_eq!(named(&app, v.focus).as_deref(), Some("kiwi.txt"));
}

fn drag_header(app: &mut App, from: f32, to: f32, button: MouseButton) {
    let y = header_y(app);
    app.on_event(&Event::MouseDown { x: from, y, button, clicks: 1 }, Instant::now());
    for k in 1..=4 {
        app.on_event(&Event::MouseMove { x: from + (to - from) * k as f32 / 4.0, y }, Instant::now());
    }
    app.on_event(&Event::MouseUp { x: to, y, button }, Instant::now());
    frame(app);
}

#[test]
fn dragging_a_column_header_moves_the_column() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    let order = app.columns();
    assert_eq!(order, [Column::Name, Column::Type, Column::Modified, Column::Folders, Column::Files, Column::Size]);
    let sort = app.tab().view_spec.sort;
    let (size, ty) = (col_rect(&app, Column::Size), col_rect(&app, Column::Type));
    drag_header(&mut app, size.x + size.w / 2.0, ty.x + 5.0, MouseButton::Left);
    assert_eq!(app.columns(), [Column::Name, Column::Size, Column::Type, Column::Modified, Column::Folders, Column::Files], "Size lands before Type");
    assert_eq!(app.tab().view_spec.sort, sort, "a drag does not sort");
    assert_eq!(app.drag, Drag::None);
    let ty = col_rect(&app, Column::Type);
    let x0 = app.layout.cols[0].x + 5.0;
    drag_header(&mut app, ty.x + 20.0, x0, MouseButton::Left);
    assert_eq!(app.columns()[..3], [Column::Name, Column::Type, Column::Size], "nothing goes before Name");
    let last = *app.layout.cols.last().unwrap();
    let ty = col_rect(&app, Column::Type);
    drag_header(&mut app, ty.x + 20.0, last.right() - 2.0, MouseButton::Left);
    assert_eq!(*app.columns().last().unwrap(), Column::Type, "past the middle of the last column it becomes last");
}

#[test]
fn a_header_click_or_a_small_wobble_still_sorts_and_name_stays_first() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    deliver(&mut app, &[("a.txt", 10, false)]);
    let order = app.columns();
    let size = col_rect(&app, Column::Size);
    drag_header(&mut app, size.x + 30.0, size.x + 33.0, MouseButton::Left);
    assert_eq!(app.columns(), order);
    assert_eq!(app.tab().view_spec.sort.field, SortField::Size, "a click with a tiny wobble sorts");
    let name = app.layout.cols[0];
    drag_header(&mut app, name.x + 60.0, size.x + 30.0, MouseButton::Left);
    assert_eq!(app.columns(), order, "Name cannot be dragged");
    let ty = col_rect(&app, Column::Type);
    drag_header(&mut app, ty.x + 20.0, size.right() - 2.0, MouseButton::Right);
    assert_eq!(app.columns(), order, "a right-button drag moves nothing");
    menu_of(&mut app);
}

#[test]
fn column_changes_preserve_the_width_animation_only_for_the_same_kind_of_listing() {
    let mut tab = crate::ui::tab::TabMotion::default();
    let now = Instant::now();
    let mut cols = Columns::default();
    let initial = cols.width(Column::Type);
    tab.column_widths(&COLUMNS, &cols, 1.0, true, now);
    cols.set_width(Column::Type, initial + 50.0);
    assert!(tab.column_widths(&COLUMNS, &cols, 1.0, true, now).1);
    cols.place(Column::Size, &COLUMNS, 1);
    let midway = now + crate::ui::tab::RESIZE / 2;
    let (shown, moving) = tab.column_widths(&COLUMNS, &cols, 1.0, true, midway);
    assert!(moving);
    assert_eq!(shown[1].0, Column::Size);
    let w = shown.iter().find(|c| c.0 == Column::Type).unwrap().1;
    assert!(initial < w && w < initial + 50.0);
    let (shown, moving) = tab.column_widths(&COMPUTER_COLUMNS, &cols, 1.5, true, midway);
    assert!(!moving);
    assert!(shown.contains(&(Column::Type, ((initial + 50.0) * 1.5).round())));
    cols.toggle(Column::Type);
    let (shown, _) = tab.column_widths(&COMPUTER_COLUMNS, &cols, 1.5, false, midway);
    assert!(!shown.iter().any(|c| c.0 == Column::Type));
}

#[test]
fn placing_a_column_keeps_hidden_columns_and_name_where_they_were() {
    let kinds = [Column::Name, Column::Type, Column::Modified, Column::Size, Column::Created];
    let mut c = Columns::default();
    let shown = |c: &Columns| c.ordered(&kinds).into_iter().filter(|&x| c.shown(x)).collect::<Vec<_>>();
    assert_eq!(shown(&c), [Column::Name, Column::Type, Column::Modified, Column::Size]);
    c.place(Column::Size, &kinds, 1);
    assert_eq!(shown(&c), [Column::Name, Column::Size, Column::Type, Column::Modified]);
    c.toggle(Column::Created);
    assert_eq!(shown(&c), [Column::Name, Column::Size, Column::Type, Column::Modified, Column::Created], "a hidden column comes back where it was");
    c.place(Column::Name, &kinds, 3);
    c.place(Column::Type, &kinds, 0);
    assert_eq!(shown(&c)[..2], [Column::Name, Column::Type], "Name stays first");
    c.place(Column::Modified, &kinds, 99);
    assert_eq!(*shown(&c).last().unwrap(), Column::Modified);
    let before = c;
    c.place(Column::GitStatus, &kinds, 1);
    assert_eq!(c, before, "a column that is not shown is not placed");
    assert_eq!(c.sanitized().order, c.order, "the order stays a valid permutation");
}

fn many(n: usize) -> Vec<String> {
    (0..n).map(|k| format!("f{k:03}.txt")).collect()
}

fn finger(app: &mut App, from: (f32, f32), to: (f32, f32), steps: u32, t: Instant) -> Instant {
    app.on_event(&Event::Pointer { touch: true }, t);
    app.on_event(&Event::MouseDown { x: from.0, y: from.1, button: MouseButton::Left, clicks: 1 }, t);
    let mut at = t;
    for k in 1..=steps {
        at = t + Duration::from_millis(10 * k as u64);
        let f = k as f32 / steps as f32;
        app.on_event(&Event::MouseMove { x: from.0 + (to.0 - from.0) * f, y: from.1 + (to.1 - from.1) * f }, at);
    }
    app.on_event(&Event::MouseUp { x: to.0, y: to.1, button: MouseButton::Left }, at);
    at
}

#[test]
fn a_finger_drag_scrolls_the_list_and_a_flick_keeps_it_going() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    let names = many(200);
    let items: Vec<(&str, u64, bool)> = names.iter().map(|n| (n.as_str(), 1, false)).collect();
    deliver(&mut app, &items);
    let x = app.layout.cols[0].x + 40.0;
    let y = app.layout.list.y + 300.0;
    let t = Instant::now();
    let end = finger(&mut app, (x, y), (x, y - 200.0), 10, t);
    let after = app.tab().scroll;
    assert!((after - 200.0).abs() <= 1.0, "the list follows the finger: {after}");
    assert!(selected(&app).is_empty(), "panning selects nothing");
    assert!(app.marquee.is_none() && app.drag == Drag::None);
    app.frame(&mut Gfx::new(Mono, 1024), end + Duration::from_millis(16));
    app.frame(&mut Gfx::new(Mono, 1024), end + Duration::from_millis(100));
    let flung = app.tab().scroll;
    assert!(flung > after + 10.0, "a quick flick glides on: {after} -> {flung}");
    for k in 0..400 {
        app.frame(&mut Gfx::new(Mono, 1024), end + Duration::from_millis(116 + 16 * k));
    }
    let rest = app.tab().scroll;
    app.frame(&mut Gfx::new(Mono, 1024), end + Duration::from_secs(9));
    assert_eq!(app.tab().scroll, rest, "and comes to rest");
    let ty = line_y(&app, 3);
    finger(&mut app, (x, ty), (x, ty), 0, end + Duration::from_secs(10));
    assert_eq!(selected(&app).len(), 1, "a tap still selects");
}

#[test]
fn a_mouse_drag_in_the_list_still_draws_a_rubber_band_and_does_not_scroll() {
    let mut app = app_at(r"C:\x");
    app.animations = false;
    let names = many(200);
    let items: Vec<(&str, u64, bool)> = names.iter().map(|n| (n.as_str(), 1, false)).collect();
    deliver(&mut app, &items);
    let x = app.layout.cols[1].x + 20.0;
    let y = app.layout.list.y + 300.0;
    app.on_event(&Event::Pointer { touch: false }, Instant::now());
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseMove { x, y: y - 150.0 }, Instant::now());
    app.on_event(&Event::MouseUp { x, y: y - 150.0, button: MouseButton::Left }, Instant::now());
    assert_eq!(app.tab().scroll, 0.0);
    assert!(selected(&app).len() > 3, "the band selected rows: {:?}", selected(&app).len());
}

#[test]
fn persisted_column_ids_accept_only_permutations_of_the_original_set() {
    let default = Columns::default();
    let mut columns = default;
    columns.order.reverse();
    let mut ids = columns.order;
    ids.sort_unstable();
    assert_eq!(ids, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 32, 33, 34]);
    assert_eq!(columns.sanitized().order, columns.order);
    for id in u8::MIN..=u8::MAX {
        let mut invalid = columns;
        invalid.order[0] = id;
        let expected = if id == columns.order[0] { columns.order } else { default.order };
        assert_eq!(invalid.sanitized().order, expected, "id {id}");
    }
}

#[test]
fn platform_columns_keep_git_between_shell_and_portable_metadata() {
    use crate::ui::{GIT_COLUMNS, PORTABLE_COLUMNS, SHELL_COLUMNS};
    for (columns, windows, git) in [(&COLUMNS[..], false, false), (&REPO_COLUMNS[..], false, true), (&WINDOWS_COLUMNS[..], true, false), (&WINDOWS_REPO_COLUMNS[..], true, true)] {
        let mut expected = vec![Column::Name, Column::Type, Column::Modified, Column::Folders, Column::Files, Column::Size, Column::Volume, Column::Created, Column::Accessed, Column::FolderUsage, Column::Tag];
        if windows {
            expected.push(Column::Attributes);
            expected.extend(SHELL_COLUMNS);
        }
        if git {
            expected.extend(GIT_COLUMNS);
        }
        expected.extend(PORTABLE_COLUMNS);
        assert_eq!(columns, expected);
    }
}

#[test]
fn the_nearest_saved_parent_owns_the_view_and_its_lru_stamp() {
    let store = FolderViews::default();
    let root = folder_key(&loc(r"C:\a"));
    let child = folder_key(&loc(r"C:\a\b"));
    let path = loc(r"C:\a\b\c");
    let first = FolderView::default();
    let second = FolderView { zoom: 1, ..first };
    store.set_mode(root, ViewMode::Subfolders, first);
    store.set_mode(child, ViewMode::Folder, second);
    assert_eq!(store.resolve(&path), Some(first));
    assert_eq!(store.entries(), [(child, second), (root, first)]);
    store.set_mode(child, ViewMode::Subfolders, first);
    assert_eq!(store.resolve(&path), Some(second));
    assert_eq!(store.entries(), [(root, first), (child, second)]);
    assert!(store.remember(&path, first));
    assert_eq!(store.get(child), Some(first));
    store.set_mode(child, ViewMode::None, second);
    assert_eq!(store.deep_keys(), [root]);
    assert!(store.remember(&path, second));
    assert_eq!(store.entries(), [(root, second)]);
    store.clear();
    assert!(!store.remember(&path, first));
    assert!(store.is_empty());
}

fn requested_sizes(app: &mut App) -> Vec<(u32, Vec<u8>)> {
    app.drain_effects().filter_map(|e| if let Effect::Provider { req: ProviderRequest::DirSizes { items, .. }, .. } = e { Some(items) } else { None }).flatten().collect()
}

fn folder_size(app: &App, i: usize) -> (u64, bool) {
    let e = app.tab().view.as_ref().unwrap().listing().entries[i];
    (e.size, e.attrs & attr::SIZE_KNOWN != 0)
}

fn touch(app: &mut App, name: &str) {
    let (tab, gen) = (app.tab().id, app.tab().gen);
    let change = crate::listing::DirChange { label: crate::listing::Label::Keep, name: name.into(), kind: crate::listing::ChangeKind::Modified, meta: Some(Meta { attrs: attr::DIR, ..Default::default() }) };
    app.on_provider_event(ProviderEvent::Changes { tab, gen, changes: vec![change] }, Instant::now());
    app.poll();
}

fn counted(app: &mut App, idx: u32, size: u64, now: Instant) {
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(ProviderEvent::DirSize { tab, gen, idx, stats: crate::listing::DirStats { size, ..Default::default() } }, now);
}

fn app_with_busy_and_quiet() -> App {
    let mut app = app_at(r"C:\x");
    run(&mut app, "view.auto_sizes");
    deliver_with(&mut app, &[("busy", 0, true), ("quiet", 0, true)], None);
    counted(&mut app, 0, 42, Instant::now());
    counted(&mut app, 1, 7, Instant::now());
    requested_sizes(&mut app);
    app
}

#[test]
fn a_cancelled_or_skipped_recount_never_leaves_the_old_size_as_the_current_one() {
    let mut app = app_with_busy_and_quiet();
    let fire = |app: &mut App| {
        app.on_event(&Event::Timer, Instant::now() + Duration::from_secs(3));
    };
    let recounting = |app: &mut App| {
        touch(app, "busy");
        fire(app);
        assert_eq!(requested_sizes(app), [(0, b"busy".to_vec())]);
    };
    for interrupt in [|app: &mut App| (0..2).for_each(|_| run(app, "view.auto_sizes")), |app: &mut App| (0..2).for_each(|_| app.toggle_column(Column::Size)), |app: &mut App| [false, true].into_iter().for_each(|on| app.set_sizes_allowed(1, on))] {
        recounting(&mut app);
        interrupt(&mut app);
        assert_eq!(folder_size(&app, 0), (42, true));
        fire(&mut app);
        assert_eq!(requested_sizes(&mut app), [(0, b"busy".to_vec())], "the interrupted count starts again");
        counted(&mut app, 0, 42, Instant::now());
    }
    recounting(&mut app);
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(ProviderEvent::SizesSkipped { tab, gen, items: vec![0] }, Instant::now());
    assert_eq!((folder_size(&app, 0), folder_size(&app, 1)), ((0, false), (7, true)), "a skipped count leaves no outdated number");
    fire(&mut app);
    assert_eq!(requested_sizes(&mut app), [], "a skipped folder is not asked for in a loop");
    app.compute_dir_sizes();
    assert_eq!(requested_sizes(&mut app), [(0, b"busy".to_vec())]);
}

#[test]
fn a_folder_that_changed_behind_a_filter_is_counted_when_it_shows_again() {
    let mut app = app_with_busy_and_quiet();
    let hidden_changes = |app: &mut App| {
        touch(app, "busy");
        app.on_event(&Event::Timer, Instant::now() + Duration::from_secs(3));
        assert_eq!(requested_sizes(app), [], "a hidden folder is not walked");
    };
    app.open_filter();
    app.filter_insert("quiet");
    hidden_changes(&mut app);
    touch(&mut app, "new");
    app.close_filter();
    assert_eq!(requested_sizes(&mut app), [(2, b"new".to_vec())]);
    counted(&mut app, 2, 1, Instant::now());
    app.on_event(&Event::Timer, Instant::now() + Duration::from_secs(3));
    assert_eq!(requested_sizes(&mut app), [(0, b"busy".to_vec())]);
    counted(&mut app, 0, 43, Instant::now());
    app.types_command(crate::ui::menu::TypeCmd::All(false));
    hidden_changes(&mut app);
    app.types_command(crate::ui::menu::TypeCmd::All(true));
    app.on_event(&Event::Timer, Instant::now() + Duration::from_secs(3));
    assert_eq!(requested_sizes(&mut app), [(0, b"busy".to_vec())]);
}

#[test]
fn a_busy_folder_keeps_its_size_and_is_recounted_with_growing_pauses() {
    let mut app = app_with_busy_and_quiet();
    let (requested, size) = (requested_sizes, |app: &App| folder_size(app, 0));
    for _ in 0..5 {
        touch(&mut app, "busy");
    }
    assert_eq!((requested(&mut app), size(&app)), (vec![], (42, true)), "the known size stays until the next count");
    let later = Instant::now() + Duration::from_secs(3);
    app.on_event(&Event::Timer, later);
    assert_eq!(requested(&mut app), [(0, b"busy".to_vec())], "only the changed folder is counted again");
    touch(&mut app, "busy");
    app.on_event(&Event::Timer, later + Duration::from_secs(3));
    assert_eq!(requested(&mut app), [], "one count of a folder runs at a time");
    let done = later + Duration::from_secs(30);
    counted(&mut app, 0, 50, done);
    assert_eq!(size(&app), (50, true));
    app.on_event(&Event::Timer, done + Duration::from_secs(60));
    assert_eq!(requested(&mut app), [], "a slow count is followed by a longer pause");
    app.on_event(&Event::Timer, done + Duration::from_secs(200));
    assert_eq!(requested(&mut app), [(0, b"busy".to_vec())]);
    let done = done + Duration::from_secs(230);
    counted(&mut app, 0, 60, done);
    touch(&mut app, "new");
    assert_eq!(requested(&mut app), [(2, b"new".to_vec())], "a new folder is counted at once");
    counted(&mut app, 2, 1, Instant::now());
    touch(&mut app, "busy");
    app.on_event(&Event::Timer, Instant::now() + Duration::from_secs(60));
    assert_eq!(requested(&mut app), [], "a cheap count of a new folder does not shorten the pause of the slow one");
}

#[test]
fn a_change_during_a_count_starts_another_one() {
    let mut app = app_at(r"C:\x");
    run(&mut app, "view.auto_sizes");
    deliver_with(&mut app, &[("big", 0, true), ("quiet", 0, true)], None);
    touch(&mut app, "big");
    assert_eq!(requested_sizes(&mut app), [], "one count of a folder runs at a time");
    counted(&mut app, 0, 42, Instant::now());
    counted(&mut app, 1, 7, Instant::now());
    assert_eq!(folder_size(&app, 0), (42, true));
    let later = Instant::now() + Duration::from_secs(3);
    app.on_event(&Event::Timer, later);
    assert_eq!(requested_sizes(&mut app), [(0, b"big".to_vec())], "the first count may have missed the change");
}

#[test]
fn a_folder_skipped_after_a_change_is_not_asked_for_again() {
    let mut app = app_at(r"C:\x");
    run(&mut app, "view.auto_sizes");
    deliver_with(&mut app, &[("big", 0, true)], None);
    touch(&mut app, "big");
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(ProviderEvent::SizesSkipped { tab, gen, items: vec![0] }, Instant::now());
    app.on_event(&Event::Timer, Instant::now() + Duration::from_secs(60));
    assert_eq!(requested_sizes(&mut app), []);
}

#[test]
fn folders_that_show_up_are_counted() {
    let mut app = app_at(r"C:\x");
    run(&mut app, "view.auto_sizes");
    let names = [("plain", attr::DIR), ("secret", attr::DIR | attr::HIDDEN)];
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for (name, attrs) in names {
        let i = listing.push(name.as_bytes(), Meta { attrs, ..Default::default() });
        keys.push(listing.name(i));
    }
    let mut order = Vec::new();
    sort::sort(&listing, &keys, t.view_spec, &mut order);
    t.slot.publish(Arc::new(DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view: t.view_spec, done: true, error: None, elapsed: Duration::ZERO }));
    app.poll();
    assert_eq!(requested_sizes(&mut app), [(0, b"plain".to_vec())]);
    run(&mut app, "view.hidden");
    resort_now(&mut app);
    assert_eq!(requested_sizes(&mut app), [(1, b"secret".to_vec())]);
}
