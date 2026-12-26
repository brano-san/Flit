use super::*;
use crate::caps::Caps;
use crate::listing::{DirSnapshot, Listing, Meta};
use crate::location::Location;
use crate::sort::{self, CaseMode, SortKeys};
use crate::ui::harness::frame;
use crate::ui::menu::MenuItem;
use crate::ui::Persisted;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DAY: i64 = 864_000_000_000;
const YEAR_2000: i64 = 125_911_584_000_000_000;

fn app(unix_paths: bool, items: &[(&str, &str, Meta)]) -> App {
    let path = Location::parse(if unix_paths { "/home/u/My work" } else { r"C:\My work" }).unwrap();
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now());
    app.set_caps(Caps { unix_paths });
    if items.iter().any(|(folder, ..)| !folder.is_empty()) {
        app.toggle_subfolders();
    }
    let t = app.tab();
    let (mut listing, mut keys) = (Listing::default(), SortKeys::new(CaseMode::Insensitive));
    for (folder, name, meta) in items {
        let i = if folder.is_empty() { listing.push(name.as_bytes(), *meta) } else { listing.push_nested(name.as_bytes(), *meta, 0, folder.as_bytes()) };
        keys.push(listing.name(i));
    }
    let (view, mut order) = (t.view_spec, Vec::new());
    sort::sort(&listing, &keys, view, &mut order);
    t.slot.publish(Arc::new(DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view, done: true, error: None, elapsed: Duration::ZERO }));
    app.poll();
    app.shape_view();
    frame(&mut app);
    app
}

fn file() -> Meta {
    Meta { size: 2048, modified: YEAR_2000, ..Default::default() }
}

fn copied(app: &mut App, id: &str) -> Option<String> {
    app.drain_effects().for_each(drop);
    app.run_action(id, Instant::now());
    app.drain_effects().find_map(|e| if let Effect::SetClipboard(text) = e { Some(text) } else { None })
}

fn select_all(app: &mut App) {
    assert!(app.run_action("select.all", Instant::now()));
}

fn context_menu(app: &mut App) -> Vec<MenuItem> {
    app.drain_effects().for_each(drop);
    assert!(app.run_action("item.context_menu", Instant::now()));
    app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m.menu) } else { None }).unwrap()
}

fn lists(menu: &[MenuItem]) -> Option<Vec<String>> {
    let at = menu.iter().position(|item| matches!(item, MenuItem::Submenu { label, .. } if label == S::MenuCopyList.t()))?;
    assert!(matches!(&menu[at - 1], MenuItem::Command { label, .. } if [S::MenuCopyPath.t(), S::MenuCopyAsPath.t()].contains(&label.as_str())), "the lists follow the paths");
    let MenuItem::Submenu { items, .. } = &menu[at] else { return None };
    Some(items.iter().filter_map(|item| if let MenuItem::Command { label, .. } = item { Some(label.clone()) } else { None }).collect())
}

#[test]
fn several_items_are_copied_line_by_line_in_the_order_on_the_screen() {
    let mut app = app(false, &[("", "c.txt", file()), ("", "a b.txt", file()), ("", "b.txt", file())]);
    select_all(&mut app);
    assert_eq!(copied(&mut app, "item.copy_path").unwrap(), "\"C:\\My work\\a b.txt\"\r\n\"C:\\My work\\b.txt\"\r\n\"C:\\My work\\c.txt\"");
    assert_eq!(copied(&mut app, "item.copy_names").unwrap(), "a b.txt\r\nb.txt\r\nc.txt");
    app.run_action("view.sort.descending", Instant::now());
    app.poll();
    let shown: Vec<String> = app.tab().view.as_ref().map(|v| v.rows().iter().map(|&i| display(v.listing().name(i)).into_owned()).collect()).unwrap();
    assert_eq!(copied(&mut app, "item.copy_names").unwrap(), shown.join("\r\n"));
}

#[test]
fn paths_on_one_line_can_be_pasted_into_a_command() {
    let mut windows = app(false, &[("", "a.txt", file()), ("", "b&c.txt", file())]);
    select_all(&mut windows);
    assert_eq!(copied(&mut windows, "item.copy_paths_line").unwrap(), r#""C:\My work\a.txt" "C:\My work\b&c.txt""#);
    let mut unix = app(true, &[("", "$HOME.txt", file()), ("", "it's.txt", file())]);
    select_all(&mut unix);
    assert_eq!(copied(&mut unix, "item.copy_paths_line").unwrap(), r"'/home/u/My work/$HOME.txt' '/home/u/My work/it'\''s.txt'");
    assert_eq!(["/a/б.txt", "a;b", "a*", "~x", "", "-n"].map(posix_word), ["/a/б.txt", "'a;b'", "'a*'", "'~x'", "''", "-n"]);
}

#[test]
fn a_table_has_a_header_bytes_and_dates_and_leaves_unknown_values_empty() {
    let items =
        [("", "a\tb.txt", Meta { modified: YEAR_2000 + DAY, ..file() }), ("", "counted", Meta { attrs: attr::DIR | attr::SIZE_KNOWN, size: 7, modified: 0, ..Default::default() }), ("", "folder", Meta { attrs: attr::DIR, modified: YEAR_2000, ..Default::default() })];
    let mut app = app(true, &items);
    select_all(&mut app);
    let text = copied(&mut app, "item.copy_table").unwrap();
    let mut rows: Vec<&str> = text.split('\n').collect();
    assert_eq!(rows.remove(0), [S::MenuSortName, S::MenuSortSize, S::MenuSortModified].map(S::t).join("\t"));
    rows.sort_unstable();
    assert_eq!(rows, ["a b.txt\t2048\t2000-01-02 00:00", "counted\t7\t", "folder\t\t2000-01-01 00:00"]);
}

#[test]
fn items_from_subfolders_can_be_copied_relative_to_the_open_folder() {
    let mut app = app(false, &[("", "top.txt", file()), (r"sub\inner", "deep.txt", file())]);
    select_all(&mut app);
    let lines = |text: Option<String>| {
        let mut lines: Vec<String> = text.unwrap().lines().map(str::to_owned).collect();
        lines.sort_unstable();
        lines
    };
    assert_eq!(lines(copied(&mut app, "item.copy_relative_paths")), [r"sub\inner\deep.txt", "top.txt"]);
    assert_eq!(lines(copied(&mut app, "item.copy_names")), ["deep.txt", "top.txt"]);
    assert_eq!(lists(&context_menu(&mut app)).unwrap(), COPY_LISTS.map(|(_, label)| label.t()));
}

#[test]
fn the_menu_offers_lists_only_for_several_items() {
    for unix_paths in [false, true] {
        let mut app = app(unix_paths, &[("", "a.txt", file()), ("", "folder", Meta { attrs: attr::DIR, ..Default::default() })]);
        app.run_action("select.none", Instant::now());
        for id in COPY_LISTS.map(|(id, _)| id) {
            assert!(!app.available(id));
            assert_eq!(copied(&mut app, id), None, "{id}");
        }
        select_all(&mut app);
        let expected = [S::MenuCopyNames, S::MenuCopyPathsLine, S::MenuCopyTable].map(S::t);
        assert_eq!(lists(&context_menu(&mut app)).unwrap(), expected);
        let v = app.tab_mut().view.as_mut().unwrap();
        v.clear_selection();
        v.set_selected(0, true);
        v.focus = Some(0);
        assert_eq!(lists(&context_menu(&mut app)), None);
        assert_eq!(copied(&mut app, "item.copy_names").unwrap(), "a.txt");
    }
}
