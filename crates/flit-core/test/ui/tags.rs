use super::*;
use crate::hash::FxHashMap;
use crate::input::{Event, MouseButton};
use crate::listing::{DirSnapshot, Listing, Meta};
use crate::sort::{CaseMode, SortKeys, ViewSpec};
use crate::tags::{FileKey, TagStore};
use crate::text::tests::Mono;
use crate::ui::{Column, Columns, MenuItem, Persisted, SearchRequest, ShellMenu};

fn tags_with(names: &[&str], files: &[(&str, u32, bool)]) -> Arc<Tags> {
    let mut s = TagStore { tags: Vec::new(), files: FxHashMap::default() };
    for (k, n) in names.iter().enumerate() {
        s.add(n, COLORS[k].1).unwrap();
    }
    let mut seen = FxHashMap::default();
    for (k, &(p, mask, dir)) in files.iter().enumerate() {
        let key = FileKey { volume: 1, id: k as u64 };
        s.update(key, FsPath::parse(p).unwrap(), |_| mask);
        seen.insert(key, (Meta { attrs: if dir { attr::DIR } else { 0 }, ..Meta::default() }, true));
    }
    Arc::new(Tags::new(1, &s, &seen))
}

fn app_with(items: &[(&str, u32)]) -> App {
    app_at(Location::parse(r"C:\x").unwrap(), crate::caps::Caps::default(), items)
}

fn app_at(path: Location, caps: crate::caps::Caps, items: &[(&str, u32)]) -> App {
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now());
    app.caps = caps;
    app.set_tags(tags_with(&["Important", "Work", "Old"], &[]));
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for &(n, mask) in items {
        let i = listing.push(n.as_bytes(), Meta::default());
        listing.set_tags(i, mask);
        keys.push(listing.name(i));
    }
    let mut order = Vec::new();
    sort::sort(&listing, &keys, ViewSpec::default(), &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view: ViewSpec::default(), done: true, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    app.poll();
    app.drain_effects().for_each(drop);
    app
}

fn select(app: &mut App, names: &[&str]) {
    let v = app.tab_mut().view.as_mut().unwrap();
    v.clear_selection();
    for n in names {
        let i = v.find(n.as_bytes()).unwrap();
        v.set_selected(i, true);
        v.focus = Some(i);
    }
}

fn resort_now(app: &mut App) {
    let job = app.drain_effects().find_map(|e| if let Effect::Resort { tab, gen, view, snap } = e { Some((tab, gen, view, snap)) } else { None });
    let (tab, gen, view, snap) = job.expect("resort requested");
    let mut order = Vec::new();
    sort::sort(&snap.listing, &snap.keys, view, &mut order);
    app.on_resorted(tab, gen, view, snap.listing.len(), order);
}

fn masks(app: &App) -> Vec<(String, u32)> {
    let v = app.tab().view.as_ref().unwrap();
    v.rows().iter().map(|&i| (String::from_utf8_lossy(v.listing().name(i)).into_owned(), v.listing().entries[i as usize].tags)).collect()
}

fn requests(app: &mut App) -> Vec<TagRequest> {
    app.drain_effects().filter_map(|e| if let Effect::Tags(r) = e { Some(r) } else { None }).collect()
}

fn menu(app: &mut App) -> ShellMenu {
    app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m) } else { None }).expect("a menu")
}

fn labels(items: &[MenuItem], out: &mut Vec<String>) {
    for i in items {
        match i {
            MenuItem::Command { label, checked, .. } => out.push(format!("{label}{}", if *checked { " *" } else { "" })),
            MenuItem::Submenu { label, items } => {
                out.push(format!("[{label}]"));
                labels(items, out);
            }
            MenuItem::Header(_) | MenuItem::Separator => {}
        }
    }
}

fn pick(app: &mut App, text: Option<&str>, row: usize) {
    if let Some(t) = text {
        app.palette_insert(t);
    }
    app.run_palette_item(row, Instant::now());
}

fn path(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

#[test]
fn disabled_tags_hide_actions_marks_and_columns_and_restore_the_view() {
    use crate::sort::SortField;
    use crate::ui::settings;
    let mut app = app_with(&[("a.txt", 1), ("b.txt", 0)]);
    app.animations = false;
    select(&mut app, &["a.txt"]);
    let now = Instant::now();
    for id in ["view.column.tag", "view.group.tag", "view.sort.tag", "tags.quick"] {
        assert!(app.run_action(id, now));
    }
    assert!(app.quick_tags);
    let original = app.tab().folder_view();
    let data = app.tags().clone();
    app.drain_effects().for_each(drop);
    app.apply_doc(&settings::parse(r#"{"general.tags_enabled":false}"#));
    assert!(!app.quick_tags && !app.taggable_here());
    assert!(app.nav.sidebar.items.iter().all(|i| i.section != crate::ui::sidebar::Section::Tags));
    assert_eq!(app.mark_reserve(1), 0.0);
    assert!(!app.columns().contains(&Column::Tag));
    assert_eq!(app.tab().view_spec.sort.field, SortField::Name);
    assert_eq!(app.tab().view_spec.group.field, GroupField::None);
    assert_eq!(app.tab().folder_view(), original);
    assert_eq!(edit_tags_shown(&mut app), None);
    for id in ["view.column.tag", "view.group.tag", "view.sort.tag", "tags.quick", "tags.new", "tags.manage", "home.tags"] {
        assert!(!app.run_action(id, now));
    }
    app.toggle_tag(0);
    app.remove_tags();
    assert!(requests(&mut app).is_empty());
    app.apply_doc(&settings::parse(r#"{"general.tags_enabled":true}"#));
    assert!(Arc::ptr_eq(app.tags(), &data));
    assert!(app.mark_reserve(1) > 0.0);
    assert!(app.columns().contains(&Column::Tag));
    assert_eq!(app.tab().view_spec.sort.field, SortField::Tag);
    assert_eq!(app.tab().view_spec.group.field, GroupField::Tag);
    assert_eq!(edit_tags_shown(&mut app).unwrap()[0], "Important *");
}

#[test]
fn disabling_tags_keeps_portable_metadata_when_the_comment_changes() {
    use crate::portable_meta::{Metadata, Request};
    let mut app = app_with(&[("a.txt", 1)]);
    app.set_metadata_ads(true);
    select(&mut app, &["a.txt"]);
    app.file_metadata();
    let id = app.drain_effects().find_map(|e| if let Effect::PortableMetadata { id, .. } = e { Some(id) } else { None }).unwrap();
    let original = Metadata { tags: vec!["Keep".to_owned()], ..Default::default() };
    app.on_portable_metadata(id, Ok(original.clone()));
    assert_eq!(app.dialogs.form.as_ref().unwrap().text(3), "Keep");
    app.set_tags_enabled(false);
    assert!(!app.column_kinds().contains(&Column::PortableTags));
    assert!(app.column_kinds().contains(&Column::Comment));
    let mut form = app.dialogs.form.take().unwrap();
    assert!(form.text(3).ends_with(".xmp"));
    form.set_text(2, "New comment");
    assert!(app.submit_portable_metadata(form, 0).is_none());
    let saved = app.drain_effects().find_map(|e| if let Effect::PortableMetadata { req: Request::Store { after, .. }, .. } = e { Some(after) } else { None });
    assert_eq!(saved, Some(Metadata { comment: "New comment".to_owned(), ..original }));
}

#[test]
fn w3_quick_tags_uses_the_number_keys_only_while_enabled() {
    let mut app = app_with(&[("a.txt", 0), ("b.txt", 0)]);
    select(&mut app, &["b.txt"]);
    let now = Instant::now();
    let key = |key, mods| Event::Key { key, mods, pressed: true };
    let ctrl_shift = crate::input::Mods { ctrl: true, shift: true, alt: false };
    let number = key(crate::input::Key::Char('2'), Default::default());
    app.on_event(&key(crate::input::Key::Char('G'), ctrl_shift), now);
    app.on_event(&number, now);
    assert_eq!(requests(&mut app).len(), 1);
    app.on_event(&key(crate::input::Key::Escape, Default::default()), now);
    app.on_event(&number, now);
    assert!(requests(&mut app).is_empty());
}

#[test]
fn w3_quick_tags_keeps_tab_search_and_ignores_digits_without_a_tag() {
    use crate::input::{Key, Mods};
    let chord = |key| crate::ui::actions::ctrl_shift(Key::Char(key));
    for unix in [false, true] {
        let map = crate::ui::keymap::defaults_for(unix);
        let action = |key| map.owner(chord(key)).map(|i| crate::ui::actions::ACTIONS[i].id);
        assert_eq!(action('A'), Some("tab.search"));
        assert_eq!(action('G'), Some("tags.quick"));
    }
    let mut app = app_with(&[("a.txt", 0)]);
    select(&mut app, &["a.txt"]);
    assert!(app.run_action("tags.quick", Instant::now()));
    app.on_event(&Event::Key { key: Key::Char('9'), mods: Mods::default(), pressed: true }, Instant::now());
    assert!(requests(&mut app).is_empty());
}

#[test]
fn edit_tags_menu_checks_shared_tags_and_toggles_them() {
    let mut app = app_with(&[("a.txt", 0b011), ("b.txt", 0b010), ("c.txt", 0)]);
    select(&mut app, &["a.txt", "b.txt"]);
    app.context_menu();
    let m = menu(&mut app);
    let mut all = Vec::new();
    labels(&m.menu, &mut all);
    let at = all.iter().position(|l| l == "[Edit tags]").unwrap();
    assert_eq!(all[at + 1..at + 6], ["Important", "Work *", "Old", "New tag", "Remove tags"]);
    let k = all.iter().filter(|l| !l.starts_with('[')).position(|l| l == "Work *").unwrap();
    app.on_event(&Event::MenuCommand(k), Instant::now());
    assert_eq!(requests(&mut app), [TagRequest::Set { items: vec![path(r"C:\x\a.txt"), path(r"C:\x\b.txt")], tag: 1, on: false }]);
    app.toggle_tag(2);
    assert_eq!(requests(&mut app), [TagRequest::Set { items: vec![path(r"C:\x\a.txt"), path(r"C:\x\b.txt")], tag: 2, on: true }]);
    app.run_action("tags.remove", Instant::now());
    assert_eq!(requests(&mut app), [TagRequest::Clear(vec![path(r"C:\x\a.txt"), path(r"C:\x\b.txt")])]);
    select(&mut app, &[]);
    app.remove_tags();
    assert!(requests(&mut app).is_empty());
    assert_eq!(app.tab().status_text(), Some("Select the items to tag"));
    assert_eq!(app.selection_tags(), (0, 0));
}

fn edit_tags_shown(app: &mut App) -> Option<Vec<String>> {
    app.context_menu();
    let mut all = Vec::new();
    labels(&menu(app).menu, &mut all);
    let at = all.iter().position(|l| l == "[Edit tags]")?;
    Some(all[at + 1..at + 4].to_vec())
}

#[test]
fn linux_folders_offer_tags_and_other_places_say_where_tags_work() {
    let linux = crate::caps::Caps { unix_paths: true };
    let mut app = app_at(Location::parse("/home/me").unwrap(), linux, &[("a.txt", 0b001), ("b.txt", 0)]);
    select(&mut app, &["a.txt"]);
    assert_eq!(edit_tags_shown(&mut app).unwrap(), ["Important *", "Work", "Old"]);
    app.toggle_tag(1);
    assert_eq!(requests(&mut app), [TagRequest::Set { items: vec![path("/home/me/a.txt")], tag: 1, on: true }]);
    let now = Instant::now();
    app.on_tags(TagEvent::Changed { tags: app.tags().clone(), files: vec![(path("/home/me/b.txt"), 0b100), (path("/home/Me/a.txt"), 0b010)], dropped: None }, now);
    let mut got = masks(&app);
    got.sort();
    assert_eq!(got, [("a.txt".into(), 0b001), ("b.txt".into(), 0b100)], "Linux folders match by exact case");
    let mut wsl = app_at(Location::Wsl { distro: "U".into(), path: path("/home/me") }, crate::caps::Caps::default(), &[("a.txt", 0)]);
    select(&mut wsl, &["a.txt"]);
    assert_eq!(edit_tags_shown(&mut wsl), None, "WSL folders on Windows stay untaggable");
    wsl.toggle_tag(0);
    assert!(requests(&mut wsl).is_empty());
    assert_eq!(wsl.tab().status_text(), Some("Tags work only for items on local NTFS drives"));
    let mut trash = app_at(Location::recycle_bin(), linux, &[("old.txt", 0)]);
    select(&mut trash, &["old.txt"]);
    trash.toggle_tag(0);
    assert!(requests(&mut trash).is_empty());
    assert_eq!(trash.tab().status_text(), Some("Tags work only for items on local disks with ext4, Btrfs, XFS or a similar file system"));
}

#[test]
fn changes_from_the_store_retag_open_folders_and_wait_for_new_entries() {
    let mut app = app_with(&[("a.txt", 0), ("b.txt", 0b100), ("c.txt", 0b010)]);
    app.run_action("view.sort.tag", Instant::now());
    resort_now(&mut app);
    let now = Instant::now();
    let fresh = tags_with(&["Important", "Work", "Old"], &[(r"C:\x\a.txt", 0b001, false)]);
    let files = vec![(path(r"C:\x\a.txt"), 0b001), (path(r"C:\x\later.txt"), 0b010), (path(r"C:\elsewhere\z.txt"), 0b010)];
    app.on_tags(TagEvent::Changed { tags: fresh.clone(), files, dropped: None }, now);
    assert!(Arc::ptr_eq(app.tags(), &fresh));
    assert_eq!(app.tag_fixes.len(), 1, "only the entry the open folder has not shown yet waits");
    let order: Vec<String> = masks(&app).into_iter().map(|m| m.0).collect();
    assert_eq!(order, ["a.txt", "c.txt", "b.txt"]);
    app.apply_tag_fixes(now + FIX_WINDOW + Duration::from_secs(1));
    assert!(app.tag_fixes.is_empty(), "fixes expire");
    let nested = vec![(path(r"C:\x\closed\f.txt"), 0b010)];
    app.on_tags(TagEvent::Changed { tags: fresh, files: nested, dropped: None }, now);
    assert!(app.tag_fixes.is_empty(), "a folder that is not listed has nothing to wait for");
    app.on_tags(TagEvent::Changed { tags: tags_with(&["Important", "Old"], &[]), files: Vec::new(), dropped: Some(1) }, now);
    let mut got = masks(&app);
    got.sort();
    assert_eq!(got, [("a.txt".into(), 0b01), ("b.txt".into(), 0b10), ("c.txt".into(), 0)]);
    assert_eq!(app.tag_defs().len(), 2);
    app.on_tags(TagEvent::Status("Tagged".into()), now);
    assert_eq!(app.accessibility().by_name("Tagged").unwrap().role, crate::a11y::Role::Status);
    app.on_tags(TagEvent::Error("Nope".into()), now);
    assert_eq!(app.accessibility().by_name("Nope").unwrap().role, crate::a11y::Role::Alert);
    assert_eq!(app.tab().status_text(), Some("Nope"));
}

#[test]
fn palette_flows_create_rename_recolor_and_delete_tags() {
    let mut app = app_with(&[("a.txt", 0)]);
    select(&mut app, &["a.txt"]);
    app.run_action("tags.new", Instant::now());
    pick(&mut app, Some("work"), 0);
    assert_eq!(app.tab().status_text(), Some("A tag with this name already exists"));
    assert!(matches!(&app.nav.palette, Some(p) if matches!(&p.pick, Pick::Tags(TagPick::Name { tag: None, .. }))));
    app.close_palette();
    app.run_action("tags.new", Instant::now());
    pick(&mut app, Some(" Travel "), 0);
    let p = app.nav.palette.as_ref().unwrap();
    assert_eq!(p.titles.len(), COLORS.len());
    pick(&mut app, None, 3);
    assert_eq!(requests(&mut app), [TagRequest::Create { name: "Travel".into(), color: COLORS[3].1, assign: vec![path(r"C:\x\a.txt")] }]);

    app.run_action("tags.manage", Instant::now());
    assert_eq!(app.nav.palette.as_ref().unwrap().titles, ["Important", "Work", "Old", "New tag"]);
    pick(&mut app, None, 1);
    pick(&mut app, None, 0);
    pick(&mut app, Some("Job"), 0);
    assert_eq!(requests(&mut app), [TagRequest::Rename { tag: 1, name: "Job".into() }]);
    app.run_action("tags.manage", Instant::now());
    pick(&mut app, None, 2);
    pick(&mut app, None, 1);
    assert_eq!(app.nav.palette.as_ref().unwrap().titles[0], "Red");
    pick(&mut app, None, 5);
    assert_eq!(requests(&mut app), [TagRequest::Recolor { tag: 2, color: COLORS[5].1 }]);
    app.run_action("tags.manage", Instant::now());
    pick(&mut app, None, 0);
    pick(&mut app, None, 2);
    pick(&mut app, None, 1);
    assert!(requests(&mut app).is_empty(), "Cancel deletes nothing");
    app.run_action("tags.manage", Instant::now());
    pick(&mut app, None, 0);
    pick(&mut app, None, 2);
    assert!(app.nav.palette.as_ref().unwrap().titles[0].contains("\"Important\""));
    pick(&mut app, None, 0);
    assert_eq!(requests(&mut app), [TagRequest::Delete(0)]);
}

#[test]
fn sidebar_tags_search_and_open_their_items() {
    let mut app = app_with(&[("a.txt", 0)]);
    let files = [(r"C:\docs", 0b10, true), (r"C:\docs\x.pdf", 0b10, false), (r"C:\docs\y.pdf", 0b01, false)];
    app.set_tags(tags_with(&["Important", "Long name"], &files));
    let sb = &app.nav.sidebar;
    let first = sb.items.iter().position(|it| it.label == "Important").unwrap();
    assert_eq!((sb.tag_of(first), sb.tag_of(first + 1), sb.tag_of(first + 2)), (Some(0), Some(1), None));
    app.open_side_item(first + 1, false, Instant::now());
    let query = app.drain_effects().find_map(|e| if let Effect::Search(SearchRequest::Query { text, .. }) = e { Some(text) } else { None });
    assert_eq!(query.as_deref(), Some("tag:\"Long name\""));
    assert!(app.search_active());
    app.close_search();
    let r = app.nav.sidebar.rects[first];
    app.on_event(&Event::MouseDown { x: r.x + 5.0, y: r.y + 5.0, button: MouseButton::Right, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x: r.x + 5.0, y: r.y + 5.0, button: MouseButton::Right }, Instant::now());
    let mut all = Vec::new();
    labels(&menu(&mut app).menu, &mut all);
    assert_eq!(all, ["Show items with this tag", "Open all tagged items", "New tag", "Manage tags"]);
    app.open_all_tagged(1, Instant::now());
    let fx: Vec<Effect> = app.drain_effects().collect();
    let opened: Vec<String> = fx.iter().filter_map(|e| if let Effect::Provider { req: ProviderRequest::Open { path, .. }, .. } = e { Some(path.display().into_owned()) } else { None }).collect();
    assert_eq!(opened, [r"C:\docs\x.pdf"]);
    assert_eq!(app.tabs.items.len(), 2, "the tagged folder opens in a new tab");
}

#[test]
fn tag_column_is_opt_in_and_shows_names_and_marks() {
    let mut app = app_with(&[("a.txt", 0b011), ("b.txt", 0)]);
    app.animations = false;
    assert!(!app.columns().contains(&Column::Tag));
    app.run_action("view.column.tag", Instant::now());
    assert_eq!(app.columns().last(), Some(&Column::Tag));
    app.tab_mut().columns.set_width(Column::Tag, 180.0);
    assert_eq!(app.tab().columns.width(Column::Tag), 180.0);
    assert_eq!(Columns { hidden: 0x81, ..Columns::default() }.sanitized().hidden, 0x80);
    let a = app.tab_mut().view.as_mut().unwrap().find(b"a.txt").unwrap();
    let arena = bumpalo::Bump::new();
    let v = app.tab().view.as_ref().unwrap();
    assert_eq!(app.cell_text(&arena, v.listing(), a, Column::Tag), "Important, Work");
    app.run_action("view.column.tag", Instant::now());
    let mut g = Gfx::new(Mono, 2048);
    app.frame(&mut g, Instant::now());
    let dots = g.dl.instances.len();
    app.tab_mut().view.as_mut().unwrap().set_tags(&[(a, 0)]);
    app.frame(&mut g, Instant::now());
    assert_eq!(g.dl.instances.len() + 2, dots, "one mark per tag");
}

#[test]
fn finished_moves_and_copies_carry_tags() {
    let mut app = app_with(&[("a.txt", 1)]);
    let report = |op| OpReport::new(op, vec![(path(r"C:\x\a.txt"), path(r"D:\y\a.txt"))]);
    let local = ProviderId::Local;
    app.tags_moved(&local, &report(FileOp::Copy { items: Vec::new(), dest: path(r"D:\y") }));
    app.set_tags(tags_with(&["Important"], &[(r"C:\x\a.txt", 1, false)]));
    app.tags_moved(&local, &report(FileOp::Link { items: Vec::new(), dest: path(r"D:\y") }));
    assert!(requests(&mut app).is_empty(), "nothing is tagged or the operation keeps the files");
    app.tags_moved(&local, &report(FileOp::Move { items: Vec::new(), dest: path(r"D:\y") }));
    app.tags_moved(&local, &report(FileOp::Copy { items: Vec::new(), dest: path(r"D:\y") }));
    let pairs = vec![(path(r"C:\x\a.txt"), path(r"D:\y\a.txt"))];
    assert_eq!(requests(&mut app), [TagRequest::Moved { pairs: pairs.clone(), copy: false }, TagRequest::Moved { pairs, copy: true }]);
    let linux = OpReport::new(FileOp::Rename { item: path("/h/a:b"), name: b"c".to_vec() }, vec![(path("/h/a:b"), path("/h/c"))]);
    app.tags_moved(&ProviderId::Wsl("U".into()), &linux);
    let pairs = vec![(path("\\\\wsl.localhost\\U\\h\\a\u{F03A}b"), path(r"\\wsl.localhost\U\h\c"))];
    assert_eq!(requests(&mut app), [TagRequest::Moved { pairs, copy: false }], "tags keep Windows paths for WSL files");
}

#[test]
#[cfg(windows)]
fn cloud_marks_show_files_away_from_the_device_and_files_kept_on_it() {
    assert_eq!(cloud_mark(attr::ONLINE_ONLY), Some((G_CLOUD, false)));
    assert_eq!(cloud_mark(attr::OFFLINE), Some((G_CLOUD, false)));
    assert_eq!(cloud_mark(attr::PINNED), Some((G_ON_DEVICE, true)));
    assert_eq!(cloud_mark(attr::PINNED | attr::ONLINE_ONLY), Some((G_ON_DEVICE, true)), "a pinned file being downloaded already shows as kept");
    assert_eq!(cloud_mark(attr::READONLY | attr::HIDDEN), None);
}
