use super::*;
use crate::input::{Event, MouseButton};
use crate::text::tests::Mono;
use crate::ui::{DragEvent, MenuItem, Persisted, Spot};
use std::time::Duration;

fn loc(s: &str) -> Location {
    Location::parse(s).unwrap()
}

fn drive(letter: char) -> Drive {
    Drive { path: FsPath::parse(&format!("{letter}:\\")).unwrap(), label: format!("Disk ({letter}:)"), total: 100, free: 100, file_system: String::new(), removable: false, unmounted: false, kind: None, remote: None }
}

#[test]
fn pinned_items_get_labels_and_glyphs() {
    let mut sb = Sidebar::default();
    sb.state.pinned = vec![Location::computer(), loc("wsl://Debian/"), loc(r"C:\"), loc(r"C:\work\proj"), loc("wsl://Debian/home/u")];
    sb.places = Arc::new(Places { folders: vec![(KnownFolder::Music, loc(r"C:\Users\u\Music"))], drives: vec![drive('C')], wsl: vec!["Debian".into()], ..Default::default() });
    sb.rebuild();
    let got: Vec<(&str, &str, Section)> = sb.items.iter().map(|it| (it.label.as_str(), it.glyph, it.section)).collect();
    assert_eq!(
        got,
        [
            ("This PC", G_DRIVE, Section::Bookmarks),
            ("Debian (WSL)", G_LINUX, Section::Bookmarks),
            ("C:", G_DRIVE, Section::Bookmarks),
            ("proj", G_FOLDER, Section::Bookmarks),
            ("u", G_FOLDER, Section::Bookmarks),
            ("Disk (C:)", G_DRIVE, Section::Storage),
            ("This PC", G_DRIVE, Section::Places),
            ("Music", G_MUSIC, Section::Places),
            ("Home", G_HOME, Section::Places),
            ("Debian", G_LINUX, Section::Wsl),
        ]
    );
    assert_eq!(sb.items[5].usage, Some(0.0));
    assert!(sb.is_pinned(&loc(r"C:\")));
    assert!(!sb.is_pinned(&loc(r"C:\Users\u\Music")));
}

#[test]
fn one_drive_is_a_place_right_after_home_with_a_cloud() {
    let mut sb = Sidebar { places: Arc::new(Places { folders: vec![(KnownFolder::Music, loc(r"C:\Users\u\Music")), (KnownFolder::OneDrive, loc(r"C:\Users\u\OneDrive")), (KnownFolder::Home, loc(r"C:\Users\u"))], ..Default::default() }), ..Default::default() };
    sb.rebuild();
    let got: Vec<(&str, &str)> = sb.items.iter().filter(|it| it.section == Section::Places).map(|it| (it.label.as_str(), it.glyph)).collect();
    assert_eq!(got[..4], [("This PC", G_DRIVE), ("u", G_HOME), ("OneDrive", G_CLOUD), ("Music", G_MUSIC)]);
    sb.places = Arc::new(Places { folders: vec![(KnownFolder::Music, loc(r"C:\Users\u\Music"))], ..Default::default() });
    sb.rebuild();
    let labels: Vec<_> = sb.items.iter().filter(|it| it.section == Section::Places).map(|it| it.label.as_str()).collect();
    assert_eq!(labels, ["This PC", "Music", "Home"]);
}

#[test]
fn business_onedrive_places_follow_personal_and_keep_preferences_when_renamed() {
    let personal = loc(r"C:\Users\u\OneDrive");
    let work = loc(r"D:\Sync\Work");
    let other = loc(r"D:\Sync\Lab");
    let mut sb = Sidebar {
        places: Arc::new(Places { folders: vec![(KnownFolder::OneDrive, personal.clone()), (KnownFolder::Music, loc(r"C:\Music"))], business_onedrive: vec![("Компания".into(), work.clone()), ("OneDrive - Lab".into(), other.clone())], ..Default::default() }),
        ..Default::default()
    };
    let items = sb.section_items(Section::Places);
    let rows: Vec<_> = items.iter().skip(1).take(3).map(|it| (it.label.as_str(), &it.loc, it.glyph)).collect();
    assert_eq!(rows, [("OneDrive", &personal, G_CLOUD), ("OneDrive - Компания", &work, G_CLOUD), ("OneDrive - Lab", &other, G_CLOUD)]);
    assert_eq!(items[4].label, "Music");
    #[cfg(windows)]
    assert_eq!(place_icon_request(&items[2], &sb.places, 20), place_icon_request(&items[1], &sb.places, 20));
    sb.prefs.quick.places_hidden.push(work.clone());
    sb.prefs.quick.places.push(other.clone());
    Arc::make_mut(&mut sb.places).business_onedrive[0].0 = "Renamed".into();
    let items = sb.section_items(Section::Places);
    assert_eq!(items[0].loc, other);
    assert!(!items.iter().any(|it| it.loc == work));
    assert!(items.iter().any(|it| it.loc == personal));
    Arc::make_mut(&mut sb.places).folders.clear();
    assert_eq!(sb.section_items(Section::Places)[0].loc, other);
}

#[test]
fn business_onedrive_without_personal_uses_the_onedrive_position_and_its_own_icon() {
    let work = loc(r"D:\Sync\Work");
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (900, 400), Instant::now());
    app.set_places(Arc::new(Places { folders: vec![(KnownFolder::Desktop, loc(r"C:\Users\u\Desktop")), (KnownFolder::Home, loc(r"C:\Users\u"))], business_onedrive: vec![("Example".into(), work.clone())], ..Default::default() }));
    let sb = &app.nav.sidebar;
    let items = sb.section_items(Section::Places);
    let labels: Vec<_> = items.iter().map(|it| it.label.as_str()).collect();
    assert_eq!(labels, ["This PC", "u", "OneDrive - Example", "Desktop", "Home"]);
    assert_eq!(items[2].loc, work);
    assert_eq!(items[2].glyph, G_CLOUD);
    let (_, kind, path) = place_icon_request(&items[2], &sb.places, 20).expect("the business folder should request its own system icon");
    assert_eq!(kind, IconKind::Place);
    assert_eq!(&path, work.path());

    app.drop_place(2, 0);
    assert_eq!(app.nav.sidebar.section_items(Section::Places)[0].loc, work);
    app.place_command(PlaceCmd::HidePlace(work), Instant::now());
    let items = app.nav.sidebar.section_items(Section::Places);
    let labels: Vec<_> = items.iter().map(|it| it.label.as_str()).collect();
    assert_eq!(labels, ["This PC", "u", "Desktop", "Home"]);
}

#[test]
fn known_folders_map_to_shell_names() {
    let names: Vec<&str> = KnownFolder::ALL.iter().map(|k| k.shell_name()).collect();
    assert_eq!(names, ["shell:Profile", "shell:Desktop", "shell:Downloads", "shell:Personal", "shell:My Pictures", "shell:My Music", "shell:My Video", "shell:Favorites", "shell:OneDrive"]);
    assert_eq!(KnownFolder::ALL.map(|k| k.label())[0], "Home");
}

#[test]
fn layout_scrolls_long_lists() {
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (900, 400), Instant::now());
    assert!(app.nav.sidebar.rects.is_empty());
    let drives = ('C'..='Z').map(drive).collect();
    app.set_places(Arc::new(Places { drives, ..Default::default() }));
    let sb = &app.nav.sidebar;
    assert_eq!(sb.rects.len(), 26, "24 drives, This PC and Home");
    assert!(sb.content_h > sb.rect.h);
    let first = sb.rects[0].y;
    let mut g = Gfx::new(Mono, 1024);
    let t0 = Instant::now();
    let mut settle = |app: &mut App, from: u64| {
        for k in from..from + 40 {
            app.frame(&mut g, t0 + Duration::from_millis(16 * k));
        }
    };
    app.hover = Hit::Side(0);
    app.on_event(&crate::input::Event::Wheel { dx: 0.0, dy: -2.0 }, t0);
    settle(&mut app, 1);
    assert!(app.nav.sidebar.rects[0].y < first, "the wheel scrolls the sidebar, not the list");
    app.hover = Hit::Side(0);
    app.on_event(&crate::input::Event::Wheel { dx: 0.0, dy: -1000.0 }, t0 + Duration::from_millis(16 * 41));
    settle(&mut app, 42);
    let sb = &app.nav.sidebar;
    let end = sb.rects.last().unwrap().bottom().max(sb.headers.last().unwrap().0.bottom());
    assert!(end <= sb.list.bottom() + 0.5 && end >= sb.list.bottom() - SECTION_GAP - ROW_GAP - 1.0, "clamped at the end of the list: {end} {:?}", sb.list);
    assert_eq!(sb.list.bottom(), sb.rect.bottom(), "the list runs to the bottom without a Settings button");
    assert!(matches!(app.sidebar_hit(sb.rects[23].x + 5.0, sb.rects[23].y + 5.0), Some(Hit::Side(23))));
    assert!(app.sidebar_hit(sb.rect.right() + 50.0, sb.rect.y + 5.0).is_none());
}

#[test]
fn opening_an_unmounted_volume_asks_the_platform_to_mount_it() {
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1000, 700), Instant::now());
    let dev = FsPath::parse("/dev/sdb1").unwrap();
    app.set_places(Arc::new(Places { drives: vec![Drive { path: dev.clone(), label: "STICK".into(), total: 0, free: 0, file_system: String::new(), removable: true, unmounted: true, kind: None, remote: None }], ..Default::default() }));
    app.drain_effects().for_each(drop);
    let i = app.nav.sidebar.items.iter().position(|it| it.loc.path() == &dev).unwrap();
    app.open_side_item(i, false, Instant::now());
    let mounts: Vec<_> = app
        .drain_effects()
        .filter_map(|e| match e {
            Effect::Provider { req: ProviderRequest::Launch { launch: Launch::Mount(d), .. }, .. } => Some(d),
            _ => None,
        })
        .collect();
    assert_eq!(mounts, [dev]);
}

fn app_with_places() -> App {
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1000, 700), Instant::now());
    let usb = Drive { removable: true, label: "USB (E:)".into(), path: FsPath::parse(r"E:\").unwrap(), total: 10, free: 5, file_system: String::new(), unmounted: false, kind: None, remote: None };
    app.set_places(Arc::new(Places { drives: vec![drive('C'), usb], wsl: vec!["Debian".into()], recycle_bin: true, ..Default::default() }));
    app.set_pinned(vec![loc(r"C:\a"), loc(r"C:\b")]);
    app.drain_effects().for_each(drop);
    app
}

fn click(r: Rect, app: &mut App, button: MouseButton) {
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    app.on_event(&Event::MouseMove { x, y }, Instant::now());
    app.on_event(&Event::MouseDown { x, y, button, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x, y, button }, Instant::now());
}

fn header(app: &App, s: Section) -> Rect {
    app.nav.sidebar.headers.iter().find(|h| h.1 == s).map(|h| h.0).unwrap_or_else(|| panic!("no header {s:?}"))
}

fn menu(app: &mut App) -> ShellMenu {
    app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m) } else { None }).expect("menu shown")
}

#[test]
fn quick_access_row_stays_highlighted_while_its_context_menu_is_open() {
    let mut app = app_with_places();
    app.animations = false;
    let r = app.nav.sidebar.rects[0];
    click(r, &mut app, MouseButton::Right);
    let m = menu(&mut app);
    let now = Instant::now();
    app.on_event(&Event::ShowMenu { items: m.menu, x: m.x, y: m.y, launches: Vec::new(), kind: m.kind, shell: Vec::new(), pending: true }, now);
    let mut g = Gfx::new(Mono, 1024);
    app.frame(&mut g, now);
    app.on_event(&Event::MouseMove { x: m.x + 30.0, y: m.y + 30.0 }, now);
    let theme = *app.look.palette.area(crate::theme::Area::Sidebar);
    let row_highlight = |g: &Gfx<Mono>, r: Rect| g.dl.instances.iter().any(|i| i.rect == [r.x, r.y + 1.0, r.w, r.h - 2.0] && i.color == theme.accent_fill.0);
    g.begin(theme.bg);
    app.draw_sidebar(&mut g, &theme);
    assert!(row_highlight(&g, r));

    app.set_pinned(vec![loc(r"C:\b"), loc(r"C:\a")]);
    let moved = app.nav.sidebar.rects[1];
    g.begin(theme.bg);
    app.draw_sidebar(&mut g, &theme);
    assert!(!row_highlight(&g, r));
    assert!(row_highlight(&g, moved));

    app.on_event(&Event::Key { key: Key::Escape, mods: Default::default(), pressed: true }, now);
    g.begin(theme.bg);
    app.draw_sidebar(&mut g, &theme);
    assert!(!row_highlight(&g, moved));
}

fn labels(items: &[MenuItem]) -> Vec<String> {
    items
        .iter()
        .flat_map(|i| match i {
            MenuItem::Command { label, checked, .. } => vec![format!("{label}{}", if *checked { " *" } else { "" })],
            MenuItem::Submenu { items, .. } => labels(items),
            MenuItem::Header(_) | MenuItem::Separator => Vec::new(),
        })
        .collect()
}

fn run(app: &mut App, m: &ShellMenu, label: &str) {
    let all = labels(&m.menu);
    let k = all.iter().position(|c| c.trim_end_matches(" *") == label).unwrap_or_else(|| panic!("{label} not in {all:?}"));
    app.on_event(&Event::MenuCommand(k), Instant::now());
}

fn side_labels(app: &App) -> Vec<&str> {
    app.nav.sidebar.items.iter().map(|it| it.label.as_str()).collect()
}

fn empty_area(app: &App) -> Rect {
    let list = app.nav.sidebar.list;
    Rect::new(list.x, list.bottom() - 12.0, list.w, 8.0)
}

fn disabled(items: &[MenuItem]) -> Vec<String> {
    items.iter().filter_map(|i| if let MenuItem::Command { label, disabled: true, .. } = i { Some(label.clone()) } else { None }).collect()
}

#[test]
fn headers_fold_and_the_empty_area_menu_hides_sections() {
    let mut app = app_with_places();
    app.animations = false;
    assert_eq!(side_labels(&app), ["a", "b", "Disk (C:)", "USB (E:)", "This PC", "Recycle Bin", "Home", "Debian"]);
    click(header(&app, Section::Storage), &mut app, MouseButton::Left);
    assert_eq!(side_labels(&app), ["a", "b", "This PC", "Recycle Bin", "Home", "Debian"]);
    assert_eq!(app.nav_prefs().collapsed, ["drives"]);
    assert_eq!(app.nav.sidebar.rects.len(), app.nav.sidebar.items.len());
    click(empty_area(&app), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert!(!m.shell);
    let all = labels(&m.menu);
    for want in ["Recents *", "Bookmarks *", "Storage *", "Places *", "WSL *", "Compact sidebar"] {
        assert!(all.contains(&want.to_owned()), "{want} not in {all:?}");
    }
    assert!(!all.iter().any(|l| l.starts_with("Libraries")), "unavailable libraries are not offered: {all:?}");
    assert!(all.iter().any(|l| l.starts_with("Tags")));
    run(&mut app, &m, "WSL");
    assert!(!app.nav.sidebar.headers.iter().any(|h| h.1 == Section::Wsl));
    assert!(app.run_action("quick_access.sections", Instant::now()));
    assert!(app.nav_prefs().collapsed.is_empty() && app.nav_prefs().hidden.is_empty());
    assert_eq!(side_labels(&app).len(), 8);
}

#[test]
fn dragging_a_quick_access_header_reorders_whole_groups() {
    let mut app = app_with_places();
    app.animations = false;
    app.toggle_section_shown(Section::Storage);
    click(header(&app, Section::Places), &mut app, MouseButton::Left);
    let start = header(&app, Section::Bookmarks);
    let target = header(&app, Section::Places);
    let (x, from, to) = (start.x + start.w / 2.0, start.y + start.h / 2.0, target.bottom() - 2.0);
    let now = Instant::now();
    let button = MouseButton::Left;
    app.on_event(&Event::MouseDown { x, y: from, button, clicks: 1 }, now);
    app.on_event(&Event::MouseMove { x, y: to }, now);
    let mut gfx = Gfx::new(Mono, 1024);
    app.frame(&mut gfx, now);
    let line = header(&app, Section::Wsl).y - 1.0;
    assert!(gfx.dl.instances.iter().any(|i| i.color == app.look.palette.base.accent.0 && i.rect[1] == line && i.rect[2] > 100.0 && i.rect[3] == 2.0));
    assert!(app.nav_prefs().quick.order.is_empty());
    app.on_event(&Event::MouseUp { x, y: to, button }, now);

    let saved = app.nav_prefs();
    assert_eq!(saved.quick.order, ["recent", "folders", "drives", "pinned", "libraries", "wsl", "tags"]);
    assert_eq!(saved.collapsed, ["folders"]);
    assert_eq!(saved.hidden, ["drives"]);
    assert_eq!(app.nav_state().pinned, [loc(r"C:\a"), loc(r"C:\b")]);
    let mut restored = app_with_places();
    restored.set_nav_prefs(saved);
    let headers: Vec<_> = restored.nav.sidebar.headers.iter().map(|&(_, s)| s).collect();
    assert_eq!(headers, [Section::Recents, Section::Places, Section::Bookmarks, Section::Wsl, Section::Tags]);
}

#[test]
fn a_quick_access_header_drag_can_be_cancelled_without_folding_the_group() {
    let mut app = app_with_places();
    app.animations = false;
    let start = header(&app, Section::Bookmarks);
    let (x, y) = (start.x + start.w / 2.0, start.y + 3.0);
    let to = y + 8.0;
    let now = Instant::now();
    let button = MouseButton::Left;
    let outside = app.nav.sidebar.rect.right() + 10.0;
    for cancel in [Some(Event::Key { key: Key::Escape, mods: Mods::default(), pressed: true }), Some(Event::Focus(false)), None] {
        app.on_event(&Event::MouseDown { x, y, button, clicks: 1 }, now);
        app.on_event(&Event::MouseMove { x, y: to }, now);
        let release_x = if let Some(cancel) = cancel {
            app.on_event(&cancel, now);
            x
        } else {
            app.on_event(&Event::MouseMove { x: outside, y: to }, now);
            outside
        };
        app.on_event(&Event::MouseUp { x: release_x, y: to, button }, now);
        assert!(app.nav_prefs().quick.order.is_empty());
        assert!(app.nav_prefs().collapsed.is_empty());
    }

    app.on_event(&Event::MouseDown { x, y, button, clicks: 1 }, now);
    app.on_event(&Event::MouseMove { x, y: y + 2.0 }, now);
    app.on_event(&Event::MouseUp { x, y: y + 2.0, button }, now);
    assert_eq!(app.nav_prefs().collapsed, ["pinned"]);
}

#[test]
fn dragging_a_quick_access_header_scrolls_to_offscreen_groups() {
    let mut app = app_with_places();
    app.animations = false;
    app.set_pinned((0..30).map(|i| loc(&format!(r"C:\folder{i}"))).collect());
    let start = header(&app, Section::Recents);
    let (x, from, to) = (start.x + start.w / 2.0, start.y + start.h / 2.0, app.nav.sidebar.list.bottom() - 6.0);
    assert!(header(&app, Section::Places).y > to);
    let now = Instant::now();
    let button = MouseButton::Left;
    app.on_event(&Event::MouseDown { x, y: from, button, clicks: 1 }, now);
    app.on_event(&Event::MouseMove { x, y: to }, now);
    let mut gfx = Gfx::new(Mono, 1024);
    for frame in 0..120 {
        app.frame(&mut gfx, now + Duration::from_millis(16 * frame));
    }
    assert!(header(&app, Section::Places).bottom() < to);
    app.on_event(&Event::MouseUp { x, y: to, button }, now + Duration::from_secs(2));
    assert_eq!(app.nav_prefs().quick.order, ["pinned", "drives", "folders", "wsl", "libraries", "tags", "recent"]);
}

fn stays(items: &[MenuItem]) -> Vec<String> {
    items
        .iter()
        .flat_map(|i| match i {
            MenuItem::Command { label, stay: true, .. } => vec![label.clone()],
            MenuItem::Submenu { items, .. } => stays(items),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn section_toggles_keep_the_menu_open_and_update_the_sidebar_behind_it() {
    let mut app = app_with_places();
    click(empty_area(&app), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert_eq!(stays(&m.menu), ["Recents", "Bookmarks", "Storage", "Places", "WSL", "Tags", "Compact sidebar"], "only the show/hide toggles stay open");
    app.on_event(&Event::ShowMenu { items: m.menu, x: 300.0, y: 100.0, launches: Vec::new(), kind: m.kind, shell: Vec::new(), pending: false }, Instant::now());
    let mut g = Gfx::new(Mono, 1024);
    app.frame(&mut g, Instant::now());
    let key = |app: &mut App, key: Key| app.on_event(&Event::Key { key, mods: Mods::default(), pressed: true }, Instant::now());
    key(&mut app, Key::End);
    key(&mut app, Key::Enter);
    assert!(app.own_menu_open(), "toggling Compact leaves the menu open");
    assert!(app.nav_prefs().compact);
    app.frame(&mut g, Instant::now());
    for k in [Key::Up, Key::Right, Key::Down, Key::Down, Key::Enter] {
        key(&mut app, k);
    }
    assert!(app.own_menu_open(), "hiding a section leaves the menu open");
    assert!(app.nav.sidebar.is_hidden(Section::Storage));
    assert!(!side_labels(&app).contains(&"Disk (C:)"), "the sidebar behind the menu follows");
    key(&mut app, Key::Enter);
    assert!(app.own_menu_open() && !app.nav.sidebar.is_hidden(Section::Storage), "the same row toggles back");
    key(&mut app, Key::Escape);
    key(&mut app, Key::Up);
    key(&mut app, Key::Enter);
    assert!(!app.own_menu_open(), "ordinary commands still close the menu");
}

#[test]
fn the_header_menu_folds_shifts_shows_paths_and_clears() {
    let mut app = app_with_places();
    click(header(&app, Section::Bookmarks), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert_eq!(labels(&m.menu), ["Collapse All", "Expand All", "Show Paths", "Recents *", "Bookmarks *", "Storage *", "Places *", "WSL *", "Tags *", "Shift Group Up", "Shift Group Down", "Restore Groups Order", "Clear Bookmarks"]);
    assert_eq!(disabled(&m.menu), ["Expand All", "Restore Groups Order"], "an empty Recents still heads the list");
    run(&mut app, &m, "Shift Group Down");
    assert_eq!(app.nav_prefs().order()[..4], [Section::Recents, Section::Storage, Section::Bookmarks, Section::Places]);
    assert_eq!(side_labels(&app)[..3], ["Disk (C:)", "USB (E:)", "a"]);
    click(header(&app, Section::Storage), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert!(!disabled(&m.menu).contains(&"Restore Groups Order".to_owned()));
    assert!(!labels(&m.menu).iter().any(|l| l.starts_with("Clear")), "Storage has no last group");
    run(&mut app, &m, "Restore Groups Order");
    assert_eq!(app.nav_prefs().order(), Section::ALL);
    click(header(&app, Section::Places), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Collapse All");
    assert!(side_labels(&app).is_empty());
    click(header(&app, Section::Places), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Expand All");
    assert_eq!(side_labels(&app).len(), 8);
    click(header(&app, Section::Places), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Show Paths");
    assert!(app.nav_prefs().quick.show_paths);
    assert_eq!(app.nav.sidebar.items[0].path, r"C:\a");
    click(header(&app, Section::Bookmarks), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Clear Bookmarks");
    assert!(app.nav_state().pinned.is_empty());
    assert!(app.run_action("bookmarks.clear", Instant::now()));
}

#[test]
fn windows_known_folder_has_the_same_label_in_bookmarks_recents_and_places() {
    crate::i18n::set_lang(crate::i18n::Lang::Ru);
    let downloads = loc(r"D:\Profile\Incoming");
    let other = loc(r"D:\Work\Downloads");
    let mut app = app_with_places();
    app.set_nav_state(NavState { pinned: vec![downloads.clone()], ..Default::default() });
    app.set_places(Arc::new(Places {
        folders: vec![(KnownFolder::Downloads, downloads.clone())],
        recent: vec![Recent { name: "Incoming".into(), target: loc(r"D:\PROFILE\incoming").path().clone(), dir: true, at: 20 }, Recent { name: "Downloads".into(), target: other.path().clone(), dir: true, at: 10 }],
        ..Default::default()
    }));
    for section in [Section::Recents, Section::Bookmarks, Section::Places] {
        let row = app.nav.sidebar.items.iter().find(|it| it.section == section && it.loc.path().same(downloads.path())).unwrap();
        assert_eq!(row.label, "Загрузки");
    }
    let row = app.nav.sidebar.items.iter().find(|it| it.section == Section::Recents && it.loc == other).unwrap();
    assert_eq!(row.label, "Downloads");
}

#[test]
fn recent_files_and_folders_have_their_own_capped_group() {
    let mut app = app_with_places();
    let recent = |k: i64, dir: bool| Recent { name: format!("r{k}"), target: FsPath::parse(&format!(r"C:\r\r{k}")).unwrap(), dir, at: 100 - k };
    let mut places = (*app.nav.sidebar.places).clone();
    places.recent = (0..14).map(|k| recent(k, k % 2 == 0)).collect();
    app.set_places(Arc::new(places));
    app.drain_effects().for_each(drop);
    let labels: Vec<String> = side_labels(&app).into_iter().map(str::to_owned).collect();
    assert_eq!(labels[..3], ["r0", "r1", "r2"], "Recents come first");
    assert_eq!(app.nav.sidebar.items.iter().filter(|it| it.section == Section::Recents).count(), 10);
    assert!(app.nav.sidebar.headers.iter().any(|h| h.1 == Section::Recents));
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    let asked: Vec<(Vec<u8>, IconKind)> = app.drain_effects().filter_map(|e| if let Effect::Icon(r) = e { Some((r.path.as_bytes().to_vec(), r.kind)) } else { None }).collect();
    assert!(asked.contains(&(br"C:\r\r0".to_vec(), IconKind::Place)) && asked.contains(&(br"C:\r\r1".to_vec(), IconKind::File)), "{asked:?}");
    let file = labels.iter().position(|l| *l == "r1").unwrap();
    app.open_side_item(file, false, Instant::now());
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Open { path, .. }, .. } if path == FsPath::parse(r"C:\r\r1").unwrap())));
    let a = labels.iter().position(|l| *l == "a").unwrap();
    assert!(!app.nav.sidebar.removable(file) && app.nav.sidebar.removable(a), "only bookmarks have a remove button");
    click(app.nav.sidebar.rects[file], &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Remove from the list");
    assert!(!side_labels(&app).contains(&"r1"));
    assert_eq!(app.nav.sidebar.items.iter().filter(|it| it.section == Section::Recents).count(), 10, "the next entry moves up");
    let folder = side_labels(&app).iter().position(|l| *l == "r0").unwrap();
    app.open_side_item(folder, false, Instant::now());
    assert_eq!(app.current_location(), &loc(r"C:\r\r0"));
    click(header(&app, Section::Recents), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Clear Recents");
    assert!(!app.nav.sidebar.items.iter().any(|it| it.section == Section::Recents));
    assert!(app.nav.sidebar.headers.iter().any(|h| h.1 == Section::Recents), "a cleared Recents keeps its header");
}

fn section_toggles(app: &mut App) -> Vec<String> {
    click(empty_area(app), app, MouseButton::Right);
    let m = menu(app);
    labels(&m.menu).into_iter().filter(|l| Section::ALL.iter().any(|s| l.trim_end_matches(" *") == s.title())).collect()
}

fn shown_headers(app: &App) -> Vec<String> {
    app.nav.sidebar.headers.iter().map(|h| format!("{} *", h.1.title())).collect()
}

#[test]
fn recents_cleared_with_history_off_stay_visible_and_follow_the_sections_toggle() {
    let mut app = app_with_places();
    app.animations = false;
    app.settings.opts.recents = crate::ui::options::Recents::Never;
    let mut places = (*app.nav.sidebar.places).clone();
    places.recent = vec![Recent { name: "r".into(), target: FsPath::parse(r"C:\r").unwrap(), dir: true, at: 5 }];
    app.set_places(Arc::new(places));
    app.drain_effects().for_each(drop);
    click(header(&app, Section::Recents), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Clear Recents");
    assert!(!app.nav.sidebar.items.iter().any(|it| it.section == Section::Recents));
    assert_eq!(section_toggles(&mut app), shown_headers(&app), "the Sections menu ticks exactly what is shown");
    assert!(shown_headers(&app).contains(&"Recents *".to_owned()), "the empty section shows its header");
    app.place_command(PlaceCmd::Hide(Section::Recents), Instant::now());
    assert!(!app.nav.sidebar.headers.iter().any(|h| h.1 == Section::Recents));
    assert!(section_toggles(&mut app).contains(&"Recents".to_owned()), "a hidden section stays in the menu, unticked");
    app.place_command(PlaceCmd::Hide(Section::Recents), Instant::now());
    assert_eq!(section_toggles(&mut app), shown_headers(&app));
    let mut places = (*app.nav.sidebar.places).clone();
    places.recent_off = true;
    places.recent.clear();
    app.set_places(Arc::new(places));
    assert_eq!(section_toggles(&mut app), shown_headers(&app), "recents turned off in Windows still show the header");
}

#[test]
fn an_empty_bookmarks_section_folds_with_its_chevron_and_keeps_its_height() {
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1000, 700), Instant::now());
    app.set_places(Arc::new(Places { drives: vec![drive('C')], ..Default::default() }));
    let mut g = Gfx::new(Mono, 1024);
    let t = app.clock();
    app.frame(&mut g, t);
    let below = |app: &App| header(app, Section::Storage).y;
    let (bookmarks, storage) = (header(&app, Section::Bookmarks), below(&app));
    assert_eq!(storage - bookmarks.bottom(), (SECTION_GAP * app.scale).round(), "an empty section is its header alone, with no hint row");
    for (k, collapsing) in [(0, true), (1, false)] {
        let at = t + Duration::from_millis(1000 * k + 500);
        app.last_frame = Some(at);
        app.toggle_section(Section::Bookmarks);
        assert_eq!(app.nav.sidebar.is_collapsed(Section::Bookmarks), collapsing);
        let fold = app.nav.sidebar.fold.expect("folding an empty section animates both ways");
        assert_eq!(fold.opening, !collapsing);
        assert!(app.frame(&mut g, at + Duration::from_millis(60)), "frames run while the chevron turns");
        let turned = fold.shown(at + Duration::from_millis(60));
        assert!(turned > 0.0 && turned < 1.0, "{turned}");
        assert_eq!(below(&app), storage, "the section keeps its height mid-fold");
        app.frame(&mut g, at + FOLD + Duration::from_millis(10));
        assert!(app.nav.sidebar.fold.is_none());
        assert_eq!(below(&app), storage, "collapsed and expanded are the same height");
    }
}

type Toggle = fn(&mut App, Instant);

#[test]
fn every_way_of_toggling_quick_access_slides_it() {
    let mut app = app_with_places();
    let mut g = Gfx::new(Mono, 1024);
    let mut t = app.clock();
    app.frame(&mut g, t);
    let full = app.nav.sidebar.rect.w;
    let ways: [(&str, Toggle); 5] = [
        ("toolbar button", |a, _| {
            let r = a.tabs.panels.quick;
            click(r, a, MouseButton::Left);
        }),
        ("shortcut", |a, now| a.on_event(&Event::Key { key: Key::Char('B'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true }, now)),
        ("command", |a, now| assert!(a.run_action("quick_access.toggle", now))),
        ("filter", |a, _| a.focus_quick_filter()),
        ("layout", |a, now| {
            let mut l = a.saved_layout();
            l.quick_access = !a.nav_state().sidebar;
            a.apply_layout(&l, now);
        }),
    ];
    for (name, toggle) in ways {
        t += Duration::from_secs(1);
        app.last_frame = Some(t);
        let was = app.nav_state().sidebar;
        toggle(&mut app, t);
        let t0 = app.clock();
        assert_ne!(app.nav_state().sidebar, was, "{name} toggles Quick Access");
        assert!(app.nav.sidebar.slide.is_some(), "{name} slides");
        app.frame(&mut g, t0 + Duration::from_millis(60));
        let mid = app.nav.sidebar.rect.w;
        assert!(mid > 0.0 && mid < full, "{name}: {mid} of {full}");
        app.frame(&mut g, t0 + FOLD + Duration::from_millis(10));
        assert!(app.nav.sidebar.slide.is_none(), "{name} settles");
        assert_eq!(app.nav.sidebar.rect.w, if app.nav_state().sidebar { full } else { 0.0 }, "{name}");
        t = t0 + FOLD + Duration::from_millis(10);
    }
}

#[test]
fn section_header_labels_and_chevrons_sit_in_the_middle_of_their_hover_rect() {
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        let mut app = App::new(Persisted::default(), Vec::new(), 0, false, scale, (1200, 2000), Instant::now());
        app.set_places(Arc::new(Places { drives: vec![drive('C')], wsl: vec!["Debian".into()], recycle_bin: true, ..Default::default() }));
        let mut g = Gfx::new(Mono, 1024);
        let m = g.metrics(app.header_font());
        assert!(app.nav.sidebar.headers.len() >= 4, "{scale}");
        for &(r, section) in &app.nav.sidebar.headers {
            let mid = r.y + r.h / 2.0;
            let (icon, _, baseline, chevron) = header_parts(r, m.ascent, m.descent, scale);
            let text_mid = baseline + (m.descent - m.ascent) / 2.0;
            assert!((text_mid - mid).abs() <= 0.5, "{section:?} at {scale}: label centre {text_mid} vs {mid}");
            assert_eq!((chevron.y, chevron.h), (r.y, r.h), "{section:?} at {scale}: the chevron shares the hover rect");
            assert_eq!((icon.y, icon.h), (r.y, r.h), "{section:?} at {scale}: the header glyph shares the hover rect");
        }
    }
}

#[test]
fn compact_mode_shows_icons_only_and_is_a_core_flag() {
    let mut app = app_with_places();
    let full = app.layout.header.x;
    assert!(app.run_action("quick_access.compact", Instant::now()));
    assert!(app.nav_prefs().compact);
    assert_eq!(app.layout.header.x, COMPACT_W);
    assert!(app.layout.header.x < full);
    assert_eq!(app.nav.sidebar.splitter, Rect::default(), "no splitter in compact mode");
    let r = app.nav.sidebar.rects[0];
    assert!(matches!(app.sidebar_hit(r.right() - 3.0, r.y + 3.0), Some(Hit::Side(0))), "no pin button in compact mode");
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    click(r, &mut app, MouseButton::Left);
    assert_eq!(app.current_location(), &loc(r"C:\a"));
}

#[test]
fn item_menus_offer_place_commands() {
    let mut app = app_with_places();
    let usb = side_labels(&app).iter().position(|l| *l == "USB (E:)").unwrap();
    click(app.nav.sidebar.rects[usb], &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert!(m.shell, "items keep Show more options");
    assert_eq!(m.items, [FsPath::parse(r"E:\").unwrap()]);
    assert!(matches!(&m.menu[0], MenuItem::Submenu { label, items } if label == S::MenuOpenIn.t() && labels(items) == ["Open", "Open in new tab", "Open in new window", "Open In Right Split", "Open In Bottom Split"]));
    assert_eq!(labels(&m.menu), ["Open", "Open in new tab", "Open in new window", "Open In Right Split", "Open In Bottom Split", "Copy path", "Open in terminal", "Space map", "Pin to sidebar", "Eject", "Rename", "Properties"]);
    run(&mut app, &m, "Eject");
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Launch { launch: Launch::Eject(d), .. }, .. } if d == FsPath::parse(r"E:\").unwrap())));
    click(app.nav.sidebar.rects[0], &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert!(labels(&m.menu).contains(&"Move down".to_owned()) && !labels(&m.menu).contains(&"Move up".to_owned()));
    run(&mut app, &m, "Move down");
    assert_eq!(app.nav_state().pinned, [loc(r"C:\b"), loc(r"C:\a")]);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Pinned(p) if p.len() == 2)));
    click(app.nav.sidebar.rects[1], &mut app, MouseButton::Right);
    let m = menu(&mut app);
    run(&mut app, &m, "Open in new window");
    assert!(app.drain_effects().any(|e| matches!(e, Effect::NewWindow(r) if r[0].folder == loc(r"C:\a"))));
    let bin = side_labels(&app).iter().position(|l| *l == "Recycle Bin").unwrap();
    click(app.nav.sidebar.rects[bin], &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert!(!m.shell);
    assert_eq!(labels(&m.menu), ["Open", "Open in new tab", "Open in new window", "Open In Right Split", "Open In Bottom Split", "Move up", "Move down", "Remove item from list?", "Restore all items", "Empty Recycle Bin"]);
}

#[test]
fn places_can_be_reordered_removed_and_restored_without_changing_bookmarks() {
    let mut app = app_with_places();
    let original: Vec<_> = app.nav.sidebar.section_items(Section::Places).into_iter().map(|i| i.loc).collect();
    let bookmarks = app.nav.sidebar.state.pinned.clone();
    app.drop_place(0, original.len());
    let moved: Vec<_> = app.nav.sidebar.section_items(Section::Places).into_iter().map(|i| i.loc).collect();
    assert_eq!(moved.last(), original.first());
    app.place_command(PlaceCmd::HidePlace(original[0].clone()), Instant::now());
    assert!(!app.nav.sidebar.section_items(Section::Places).iter().any(|i| i.loc == original[0]));
    app.place_command(PlaceCmd::RestorePlaces, Instant::now());
    assert_eq!(app.nav.sidebar.section_items(Section::Places).into_iter().map(|i| i.loc).collect::<Vec<_>>(), original);
    assert_eq!(app.nav.sidebar.state.pinned, bookmarks);
}

#[test]
fn hidden_places_and_section_edits_are_offered_to_other_windows_and_folding_is_not() {
    let mut app = app_with_places();
    let mut other = app_with_places();
    let first = app.nav.sidebar.section_items(Section::Places)[0].loc.clone();
    let shown = app.nav.sidebar.shown_sections()[0];
    app.drain_effects().for_each(drop);
    type Edit<'a> = (&'a str, &'a dyn Fn(&mut App));
    let edits: [Edit; 7] = [
        ("hide a place", &|a| a.place_command(PlaceCmd::HidePlace(first.clone()), Instant::now())),
        ("move a place", &|a| a.drop_place(0, 2)),
        ("restore places", &|a| a.place_command(PlaceCmd::RestorePlaces, Instant::now())),
        ("move a section", &|a| a.place_command(PlaceCmd::Shift(shown, 1), Instant::now())),
        ("hide a section", &|a| a.place_command(PlaceCmd::Hide(Section::Storage), Instant::now())),
        ("restore the order", &|a| a.place_command(PlaceCmd::RestoreOrder, Instant::now())),
        ("show all sections", &|a| a.show_all_sections()),
    ];
    for (name, edit) in edits {
        edit(&mut app);
        let sent = app.drain_effects().find_map(|e| if let Effect::SidebarContents(p) = e { Some(p) } else { None }).expect(name);
        other.set_sidebar_contents(&sent);
        assert_eq!(other.nav_prefs(), app.nav_prefs(), "{name}");
        assert_eq!(side_labels(&other), side_labels(&app), "{name}");
        assert!(!other.drain_effects().any(|e| matches!(e, Effect::SidebarContents(_))), "{name}: a received edit is not sent back");
    }
    app.toggle_compact();
    app.toggle_section(Section::Storage);
    app.nav.sidebar.prefs.count_visit(&first);
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::SidebarContents(_))));
    let mine = app.nav_prefs();
    app.set_sidebar_contents(&other.nav_prefs());
    assert_eq!(app.nav_prefs(), mine, "the compact form, folding and visits stay in their window");
}

#[test]
fn bookmarked_files_show_as_files_open_on_click_and_take_no_drops() {
    let mut app = app_with_places();
    let file = loc(r"D:\docs\plan.txt");
    app.pin_entries(Vec::new(), vec![file.clone()]);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::PinnedFiles(f) if f == [file.clone()])));
    let i = app.nav.sidebar.items.iter().position(|it| it.loc == file).unwrap();
    assert_eq!((app.nav.sidebar.items[i].label.as_str(), app.nav.sidebar.items[i].glyph), ("plan.txt", "\u{E7C3}"));
    let before = app.current_location().clone();
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    let r = app.nav.sidebar.rects[i];
    click(r, &mut app, MouseButton::Left);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Open { path, .. }, .. } if path == *file.path())));
    assert_eq!(app.current_location(), &before, "a file bookmark does not navigate");
    let (x, y, t, none) = (r.x + 10.0, r.y + r.h / 2.0, Instant::now(), Mods::default());
    app.drag(&DragEvent::Enter { paths: vec![FsPath::parse(r"C:\x.txt").unwrap()], x, y, mods: none, allowed: 7, right: false }, t);
    assert_eq!(app.drag(&DragEvent::Drop { x, y, mods: none, allowed: 7 }, t), 0, "nothing is copied into a file");
    app.set_pinned(vec![loc(r"C:\a")]);
    app.toggle_pin(loc(r"C:\a"));
    assert!(app.drain_effects().any(|e| matches!(e, Effect::PinnedFiles(f) if f.is_empty())), "unpinned files leave the file list");
}

#[test]
fn dragging_folders_onto_pinned_pins_them_and_collapsed_sections_spring_open() {
    let mut app = app_with_places();
    let pinned = header(&app, Section::Bookmarks);
    let (x, y) = (pinned.x + 10.0, pinned.y + pinned.h / 2.0);
    let paths = vec![FsPath::parse(r"D:\new").unwrap(), FsPath::parse(r"D:\file.txt").unwrap()];
    let (t, all, none) = (Instant::now(), 7, Mods::default());
    app.drag(&DragEvent::Enter { paths: paths.clone(), x, y, mods: none, allowed: all, right: false }, t);
    assert_eq!(app.drop_caption(), Some(("Pin to %1".to_owned(), "Sidebar".to_owned())));
    assert_eq!(app.drop_spot(), Some(Spot::SideHeader(Section::Bookmarks)));
    assert_eq!(app.drag(&DragEvent::Drop { x, y, mods: none, allowed: all }, t), 4);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::PinFolders(p) if p == paths)));
    app.pin_locations(vec![loc(r"D:\new"), loc(r"C:\a")]);
    assert_eq!(app.nav_state().pinned, [loc(r"C:\a"), loc(r"C:\b"), loc(r"D:\new")]);
    app.pin_locations(vec![loc(r"C:\a")]);
    assert!(app.tab().status_text().is_some(), "nothing new to pin says so");
    app.toggle_section(Section::Storage);
    let drives = header(&app, Section::Storage);
    let (x, y) = (drives.x + 10.0, drives.y + drives.h / 2.0);
    app.drag(&DragEvent::Enter { paths, x, y, mods: none, allowed: all, right: false }, t);
    assert_eq!(app.drag(&DragEvent::Over { x, y, mods: none, allowed: all }, t), 0);
    app.drag(&DragEvent::Over { x, y, mods: none, allowed: all }, t + Duration::from_millis(300));
    assert!(app.nav.sidebar.is_collapsed(Section::Storage));
    app.drag(&DragEvent::Over { x, y, mods: none, allowed: all }, t + Duration::from_millis(600));
    assert!(!app.nav.sidebar.is_collapsed(Section::Storage), "half a second of hovering expands the section");
}

#[test]
fn nav_prefs_are_sanitized() {
    let p = NavPrefs { collapsed: vec!["x".into(); 1000], recent_hidden: (0..1000).map(|k| (FsPath::parse(r"C:\a").unwrap(), k)).collect(), ..Default::default() }.sanitized();
    assert_eq!(p.collapsed.len(), MAX_LIST);
    assert_eq!(p.recent_hidden.len(), MAX_LIST);
    assert_eq!(p.recent_hidden[0].1, 1000 - MAX_LIST as i64, "the newest are kept");
}

#[test]
fn distros_in_the_sidebar_show_their_own_icons() {
    let mut app = app_with_places();
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    let asked: Vec<(Vec<u8>, IconKind)> = app.drain_effects().filter_map(|e| if let Effect::Icon(r) = e { Some((r.path.as_bytes().to_vec(), r.kind)) } else { None }).collect();
    assert!(asked.contains(&(br"\\wsl.localhost\Debian\".to_vec(), IconKind::Volume)), "{asked:?}");
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Icon(r) if r.kind == IconKind::Volume)), "a pending icon is asked once");
}

#[test]
fn places_ask_the_system_for_their_icons_and_keep_glyphs_until_then() {
    let mut app = app_with_places();
    let offline = Drive { path: FsPath::parse(r"Z:\").unwrap(), label: "Share (Z:)".into(), total: 0, free: 0, file_system: String::new(), removable: false, unmounted: true, kind: None, remote: Some(r"\\srv\share".into()) };
    let downloads = loc(r"C:\Users\u\Downloads");
    let mut places = (*app.nav.sidebar.places).clone();
    places.folders = vec![(KnownFolder::Downloads, downloads.clone())];
    places.drives.push(offline);
    app.set_places(Arc::new(places));
    let mut store = crate::tags::TagStore { tags: Vec::new(), files: Default::default() };
    store.add("Red", 0xFF0000).unwrap();
    app.set_tags(Arc::new(Tags::new(1, &store, &Default::default())));
    app.drain_effects().for_each(drop);
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    let asked: Vec<(Vec<u8>, IconKind)> = app.drain_effects().filter_map(|e| if let Effect::Icon(r) = e { (r.size == 20).then_some((r.path.as_bytes().to_vec(), r.kind)) } else { None }).collect();
    for want in [
        (br"C:\a".to_vec(), IconKind::Place),
        (downloads.path().as_bytes().to_vec(), IconKind::Place),
        (FsPath::recycle_bin().as_bytes().to_vec(), IconKind::Place),
        (br"C:\".to_vec(), IconKind::Volume),
        (br"E:\".to_vec(), IconKind::Volume),
        (br"\\wsl.localhost\Debian\".to_vec(), IconKind::Volume),
    ] {
        assert!(asked.contains(&want), "{want:?} not in {asked:?}");
    }
    assert!(!asked.iter().any(|(p, _)| p == br"Z:\"), "an offline share is not touched");
    assert_eq!(asked.len(), 8, "{asked:?}");
    assert!(app.icons.values().all(|s| *s == crate::ui::IconState::Pending));
}

#[test]
fn every_section_header_has_its_own_glyph_before_the_title() {
    let glyphs: Vec<&str> = Section::ALL.iter().map(|s| s.glyph()).collect();
    let mut unique = glyphs.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), Section::ALL.len(), "{glyphs:?}");
    let app = app_with_places();
    for &(r, section) in &app.nav.sidebar.headers {
        let (icon, title_x, _, chevron) = header_parts(r, 10.0, 3.0, 1.0);
        assert!(r.x < icon.x && icon.right() <= title_x && title_x < chevron.x, "{section:?}");
    }
}

#[test]
fn items_are_indented_so_their_icons_line_up_with_the_header_titles() {
    for scale in [1.0, 1.5, 2.0] {
        let mut app = App::new(Persisted::default(), Vec::new(), 0, false, scale, (1200, 900), Instant::now());
        app.set_places(Arc::new(Places { drives: vec![drive('C')], recycle_bin: true, ..Default::default() }));
        let sb = &app.nav.sidebar;
        let (header_icon, title_x, _, _) = header_parts(sb.headers[0].0, 10.0, 3.0, scale);
        for &r in &sb.rects {
            let (icon, text_x) = item_parts(r, scale);
            let glyph_left = icon.x + (icon.w - (16.0 * scale).round()) / 2.0;
            assert!(glyph_left > header_icon.right(), "{scale}: items sit right of the header glyph");
            assert!((glyph_left - title_x).abs() <= 2.0 * scale, "{scale}: icon {glyph_left} vs title {title_x}");
            assert!(text_x > icon.right() - 1.0);
            assert_eq!(r.x, sb.headers[0].0.x, "hit rects stay full width");
        }
    }
}

#[test]
fn drive_icons_center_on_the_whole_row_with_its_bar_and_other_icons_on_the_label() {
    for scale in [1.0, 1.5] {
        let mut app = App::new(Persisted::default(), Vec::new(), 0, false, scale, (1200, 900), Instant::now());
        app.set_places(Arc::new(Places { drives: vec![drive('C')], recycle_bin: true, ..Default::default() }));
        let sb = &app.nav.sidebar;
        let tall = sb.rects.iter().copied().find(|r| r.h > (24.0 * scale).round()).expect("a drive row with a bar");
        let icon = item_icon(tall, scale, true);
        assert_eq!(icon.y + icon.h / 2.0, tall.y + tall.h / 2.0, "{scale}: the drive icon sits between its label and its bar");
        let plain = sb.rects.iter().copied().find(|r| r.h <= (24.0 * scale).round()).unwrap();
        assert_eq!(item_icon(plain, scale, false), item_parts(plain, scale).0);
    }
}

fn drive_bars(app: &App) -> Vec<(Rect, Rect)> {
    let sb = &app.nav.sidebar;
    sb.items.iter().zip(&sb.rects).filter(|(it, _)| it.usage.is_some()).map(|(_, &r)| (r, app.drive_bar(r))).collect()
}

#[test]
fn drive_bars_share_the_widest_label_width_and_ignore_the_sidebar_width() {
    let mut app = app_with_places();
    let mut g = Gfx::new(Mono, 1024);
    let font = app.ui_font(13.0);
    let widest = app.nav.sidebar.items.iter().filter(|it| it.usage.is_some()).map(|it| g.measure(&it.label, font)).fold(0.0, f32::max);
    assert!(widest > 0.0);
    let mut widths = Vec::new();
    for w in [240.0, 420.0] {
        let mut st = app.nav_state();
        st.sidebar_w = w;
        app.set_nav_state(st);
        app.frame(&mut g, Instant::now());
        assert_eq!(app.nav.sidebar.bar_w, widest.ceil() + BAR_MARGIN);
        let bars = drive_bars(&app);
        assert_eq!(bars.len(), 2);
        for (r, b) in &bars {
            assert_eq!(b.x, item_parts(*r, 1.0).1, "the bar starts under the label");
            assert_eq!(b.w, bars[0].1.w, "every drive bar has the same width");
        }
        widths.push(bars[0].1.w);
    }
    assert_eq!(widths, [widest.ceil() + BAR_MARGIN; 2], "a wider sidebar does not stretch the bars");
}

#[test]
fn drives_set_the_minimum_sidebar_width() {
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1200, 900), Instant::now());
    let mut g = Gfx::new(Mono, 1024);
    app.frame(&mut g, Instant::now());
    assert_eq!(app.nav.sidebar.min_w(), SIDEBAR_MIN_W, "the floor holds without drives");
    let mut st = app.nav_state();
    st.sidebar_w = SIDEBAR_MIN_W;
    app.set_nav_state(st);
    let long = Drive { label: "A very long volume label for bars (D:)".into(), ..drive('D') };
    app.set_places(Arc::new(Places { drives: vec![drive('C'), long], ..Default::default() }));
    app.frame(&mut g, Instant::now());
    let min = app.nav.sidebar.min_w();
    assert!(min > SIDEBAR_MIN_W && min == (78.0 + app.nav.sidebar.bar_w).ceil(), "{min}");
    assert_eq!(app.nav_state().sidebar_w, min, "a narrower sidebar grows to fit the bars");
    for (r, bar) in drive_bars(&app) {
        assert_eq!(bar.w, app.nav.sidebar.bar_w, "the bar fits uncut");
        assert!(bar.right() <= r.right() - 12.0 + 0.01);
    }
    app.begin_splitter_drag(min);
    app.drag_splitter(0.0, min, min);
    assert_eq!(app.nav_state().sidebar_w, min, "the splitter stops at the drive minimum");
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.on_event(&Event::Char(c), Instant::now());
    }
}

#[test]
fn alt_f_filters_quick_access_with_marks_and_escape_clears_it() {
    let mut app = app_with_places();
    let alt = Mods { ctrl: false, shift: false, alt: true };
    app.on_event(&Event::Key { key: Key::Char('F'), mods: alt, pressed: true }, Instant::now());
    assert_eq!(app.focus, Focus::Sidebar);
    assert!(app.nav.sidebar.typing);
    type_text(&mut app, "dsk");
    assert_eq!(side_labels(&app), ["Disk (C:)"]);
    assert_eq!(app.nav.sidebar.items[0].marks, [0..1, 2..4]);
    assert!(app.nav.sidebar.headers.iter().all(|h| h.1 == Section::Storage), "groups without matches are not shown");
    frame(&mut app);
    let c = app.nav.sidebar.clear;
    assert!(c.w > 0.0);
    assert_eq!(app.hit(c.x + c.w / 2.0, c.y + c.h / 2.0), Hit::QuickClear);
    click(header(&app, Section::Storage), &mut app, MouseButton::Left);
    assert_eq!(side_labels(&app), ["Disk (C:)"], "a folded group still shows its matches while filtering");
    app.on_event(&Event::Key { key: Key::Escape, mods: Mods::default(), pressed: true }, Instant::now());
    assert!(app.nav.sidebar.filter.text().is_empty());
    assert!(!side_labels(&app).contains(&"Disk (C:)"), "the fold applies again once the filter is gone");
    assert_eq!(app.nav.sidebar.field.w, 0.0);
    app.focus_quick_filter();
    let f = app.nav.sidebar.field;
    assert_eq!(app.hit(f.x + f.w / 2.0, f.y + f.h / 2.0), Hit::QuickField);
    click(f, &mut app, MouseButton::Left);
    assert!(app.nav.sidebar.typing && app.focus == Focus::Sidebar);
    type_text(&mut app, "zz");
    assert!(side_labels(&app).is_empty());
    click(app.nav.sidebar.clear, &mut app, MouseButton::Left);
    assert!(app.nav.sidebar.filter.text().is_empty());
}

#[test]
fn short_paths_drop_the_home_parent_and_trailing_separators() {
    let home = loc(r"C:\Users\brano");
    assert_eq!(short_path(&loc(r"C:\Users\brano\Downloads"), Some(&home)), r"brano\Downloads");
    assert_eq!(short_path(&loc(r"c:\users\brano"), Some(&home)), "brano");
    assert_eq!(short_path(&loc(r"C:\"), Some(&home)), "C:");
    assert_eq!(short_path(&loc(r"D:\work"), Some(&home)), r"D:\work");
    assert_eq!(short_path(&loc(r"C:\Usersx\b"), Some(&home)), r"C:\Usersx\b");
    assert_eq!(short_path(&Location::computer(), Some(&home)), "");
    assert_eq!(short_path(&Location::recycle_bin(), None), "");
}

#[test]
fn bookmarks_have_a_trash_button_that_asks_first() {
    let mut app = app_with_places();
    frame(&mut app);
    let r = app.nav.sidebar.rects[0];
    app.on_event(&Event::MouseMove { x: r.x + 5.0, y: r.y + 5.0 }, Instant::now());
    let pin = app.nav.sidebar.pin_rect(r, app.scale);
    assert_eq!(app.hit(pin.x + pin.w / 2.0, pin.y + pin.h / 2.0), Hit::SidePin(0));
    assert_eq!(app.tip_text(Hit::SidePin(0)).unwrap().line, "Remove this bookmark.");
    click(pin, &mut app, MouseButton::Left);
    assert_eq!(app.nav_state().pinned.len(), 2, "removing asks first");
    app.on_event(&Event::Key { key: Key::Enter, mods: Mods::default(), pressed: true }, Instant::now());
    assert_eq!(app.nav_state().pinned, [loc(r"C:\b")]);
    let drive = side_labels(&app).iter().position(|l| *l == "Disk (C:)").unwrap();
    assert!(!app.nav.sidebar.removable(drive));
}

#[test]
fn visits_are_counted_and_the_five_most_visited_are_offered() {
    let mut app = App::new(Persisted { path: loc(r"C:\start"), ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 700), Instant::now());
    for (path, times) in [(r"C:\a", 3), (r"C:\b", 1), (r"C:\c", 5), (r"C:\d", 2), (r"C:\e", 4), (r"C:\f", 6)] {
        for _ in 0..times {
            app.navigate(loc(path), Instant::now());
            app.navigate(loc(r"C:\start"), Instant::now());
        }
    }
    app.go_home_page(false, Instant::now());
    assert!(!app.nav_prefs().quick.visits.iter().any(|(l, _)| l.is_home_page()), "the Home page is not a folder visit");
    let top: Vec<String> = app.nav_prefs().most_visited().iter().map(|l| l.display().into_owned()).collect();
    assert_eq!(top, [r"C:\f", r"C:\c", r"C:\e", r"C:\a", r"C:\d"]);
    app.drain_effects().for_each(drop);
    let r = app.layout.nav[3];
    click(r, &mut app, MouseButton::Left);
    let m = menu(&mut app);
    assert_eq!(labels(&m.menu), ["f", "c", "e", "a", "d"]);
    run(&mut app, &m, "c");
    assert_eq!(app.current_location(), &loc(r"C:\c"));
}

#[test]
fn quick_prefs_are_sanitized() {
    let mut p = NavPrefs::default();
    p.quick.order = (0..100).map(|k| format!("x{k}")).collect();
    p.quick.visits = (0..200).map(|k| (loc(&format!(r"C:\v{k}")), 1)).collect();
    let p = p.sanitized();
    assert_eq!(p.quick.order.len(), 100, "short lists are kept as they are");
    assert!(p.quick.visits.len() <= 64);
    assert_eq!(p.order(), Section::ALL);
}

fn frame(app: &mut App) {
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
}

fn submenus(items: &[MenuItem]) -> Vec<String> {
    items.iter().filter_map(|i| if let MenuItem::Submenu { label, .. } = i { Some(label.clone()) } else { None }).collect()
}

#[test]
fn both_the_empty_area_and_the_group_header_menus_offer_sections() {
    let mut app = app_with_places();
    click(empty_area(&app), &mut app, MouseButton::Right);
    assert!(submenus(&menu(&mut app).menu).contains(&"Sections".to_owned()));
    click(header(&app, Section::Storage), &mut app, MouseButton::Right);
    let m = menu(&mut app);
    assert!(submenus(&m.menu).contains(&"Sections".to_owned()), "{:?}", labels(&m.menu));
    run(&mut app, &m, "WSL");
    assert!(app.nav.sidebar.is_hidden(Section::Wsl), "the header menu hides a group too");
}

#[test]
fn without_wsl_distributions_the_sections_menu_has_no_wsl_toggle() {
    let mut app = app_with_places();
    let mut places = (*app.nav.sidebar.places).clone();
    places.wsl.clear();
    app.set_places(Arc::new(places));
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    click(empty_area(&app), &mut app, MouseButton::Right);
    assert_eq!(stays(&menu(&mut app).menu), ["Recents", "Bookmarks", "Storage", "Places", "Tags", "Compact sidebar"]);
}

#[test]
fn dragging_a_recent_folder_or_file_onto_bookmarks_pins_it() {
    let mut app = app_with_places();
    let mut places = (*app.nav.sidebar.places).clone();
    places.recent = vec![Recent { name: "proj".into(), target: FsPath::parse(r"C:\r\proj").unwrap(), dir: true, at: 2 }, Recent { name: "notes.txt".into(), target: FsPath::parse(r"C:\r\notes.txt").unwrap(), dir: false, at: 1 }];
    app.set_places(Arc::new(places));
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    app.drain_effects().for_each(drop);
    for (name, path) in [("proj", r"C:\r\proj"), ("notes.txt", r"C:\r\notes.txt")] {
        let i = app.nav.sidebar.items.iter().position(|it| it.label == name && it.section == Section::Recents).unwrap();
        let r = app.nav.sidebar.rects[i];
        let (x, y, t, none) = (r.x + 20.0, r.y + r.h / 2.0, Instant::now(), Mods::default());
        app.on_event(&Event::MouseMove { x, y }, t);
        app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, t);
        app.on_event(&Event::MouseMove { x, y: y + 30.0 }, t);
        let dragged: Vec<FsPath> = app.drain_effects().find_map(|e| if let Effect::StartDrag(p) = e { Some(p) } else { None }).expect("the item leaves Quick Access as a drag");
        assert_eq!(dragged, [FsPath::parse(path).unwrap()]);
        let b = app.nav.sidebar.items.iter().position(|it| it.section == Section::Bookmarks).unwrap();
        let target = app.nav.sidebar.rects[b];
        let (bx, by) = (target.x + 20.0, target.y + target.h / 2.0);
        app.drag(&DragEvent::Enter { paths: dragged.clone(), x: bx, y: by, mods: none, allowed: 7, right: false }, t);
        assert_ne!(app.drag(&DragEvent::Drop { x: bx, y: by, mods: none, allowed: 7 }, t), 0);
        assert!(app.drain_effects().any(|e| matches!(e, Effect::PinFolders(p) if p == dragged)), "{name} is pinned rather than copied into the bookmark");
        app.on_event(&Event::MouseUp { x: bx, y: by, button: MouseButton::Left }, t);
    }
}

#[test]
fn bookmarks_that_no_longer_exist_leave_while_the_list_closes_the_gap() {
    let mut app = app_with_places();
    app.set_pinned(vec![loc(r"C:\a"), loc(r"C:\gone"), loc(r"C:\b")]);
    app.set_places(app.nav.sidebar.places.clone());
    assert!(app.drain_effects().any(|e| matches!(e, Effect::CheckPlaces(p) if p.len() == 3)), "the places worker is asked, the UI thread never stats");
    let mut g = Gfx::new(Mono, 1024);
    let t0 = Instant::now();
    app.frame(&mut g, t0);
    let b = |app: &App| app.nav.sidebar.items.iter().position(|it| it.loc == loc(r"C:\b")).unwrap();
    let before = app.nav.sidebar.rects[b(&app)].y;
    app.forget_missing(&[FsPath::parse(r"C:\gone").unwrap()]);
    assert_eq!(app.nav_state().pinned, [loc(r"C:\a"), loc(r"C:\b")]);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Pinned(p) if p.len() == 2)));
    assert!(app.frame(&mut g, Instant::now()), "the gap is animated");
    let during = app.nav.sidebar.rects[b(&app)].y;
    assert!(during > before - 26.0 && during <= before, "{before} {during}");
    let later = Instant::now() + std::time::Duration::from_millis(400);
    assert!(!app.frame(&mut g, later), "and then the list is idle");
    assert!(app.nav.sidebar.rects[b(&app)].y < before - 20.0, "the next bookmark moved up into the gap");
    app.animations = false;
    app.forget_missing(&[FsPath::parse(r"C:\a").unwrap()]);
    assert!(!app.frame(&mut g, later) && app.nav.sidebar.leaving.is_empty(), "without animations it goes at once");
}

#[test]
fn a_section_folds_with_a_short_height_animation_and_its_chevron_turns() {
    let mut app = app_with_places();
    let mut g = Gfx::new(Mono, 1024);
    app.frame(&mut g, Instant::now());
    let storage = |app: &App| header(app, Section::Storage).y;
    let open_y = storage(&app);
    app.toggle_section(Section::Bookmarks);
    assert!(app.nav.sidebar.items.iter().any(|it| it.section == Section::Bookmarks), "the rows stay while they fold away");
    assert!(app.frame(&mut g, Instant::now()));
    let mid = storage(&app);
    let end = Instant::now() + std::time::Duration::from_millis(400);
    assert!(!app.frame(&mut g, end));
    let closed_y = storage(&app);
    assert!(closed_y < open_y && mid >= closed_y && mid <= open_y, "{open_y} {mid} {closed_y}");
    assert!(!app.nav.sidebar.items.iter().any(|it| it.section == Section::Bookmarks));
    app.toggle_section(Section::Bookmarks);
    assert!(app.nav.sidebar.fold.is_some_and(|f| f.opening) && app.frame(&mut g, Instant::now()));
    assert!(!app.frame(&mut g, end + std::time::Duration::from_millis(400)), "the fold runs on the frame clock");
    assert_eq!(storage(&app), open_y);
    app.animations = false;
    app.toggle_section(Section::Bookmarks);
    assert!(app.nav.sidebar.fold.is_none() && !app.frame(&mut g, Instant::now() + std::time::Duration::from_millis(800)));
}

#[test]
fn quick_access_rows_match_details_rows_at_default_settings_and_space_out_between_them() {
    let mut app = app_with_places();
    let mut g = Gfx::new(Mono, 1024);
    app.frame(&mut g, Instant::now());
    assert_eq!(app.layout.mode, crate::ui::LayoutMode::Details);
    let sb = &app.nav.sidebar;
    let plain: Vec<Rect> = sb.items.iter().zip(&sb.rects).filter(|(i, _)| i.usage.is_none()).map(|(_, r)| *r).collect();
    assert!(plain.len() >= 3);
    assert!(plain.iter().all(|r| r.h == app.layout.row_h), "Quick Access rows are as tall as Details rows: {} vs {}", plain[0].h, app.layout.row_h);
    assert_eq!(app.s(PLACE_ICON), app.layout.icon, "and their icons are the same size");
    assert_eq!(app.ui_font(13.0), app.content_font(13.0), "and their text the same font");
    let pitch = plain[1].y - plain[0].y;
    assert!(pitch > plain[0].h, "the extra room goes between rows, not into them");
    app.set_ui_scale(150);
    app.set_content_scale(150);
    app.frame(&mut g, Instant::now());
    let sb = &app.nav.sidebar;
    let r = sb.items.iter().zip(&sb.rects).find(|(i, _)| i.usage.is_none()).unwrap().1;
    assert_eq!(r.h, app.layout.row_h, "equal scales keep them equal");
}

fn side_key(app: &mut App, key: Key) {
    app.on_event(&Event::Key { key, mods: Mods::default(), pressed: true }, Instant::now());
}

fn cursor_label(app: &App) -> Option<&str> {
    let sb = &app.nav.sidebar;
    sb.head.is_none().then(|| sb.items[sb.cursor].label.as_str())
}

#[test]
fn left_and_right_fold_sections_from_the_keyboard() {
    let mut app = app_with_places();
    app.animations = false;
    app.cycle_sidebar_focus();
    side_key(&mut app, Key::Home);
    side_key(&mut app, Key::Down);
    side_key(&mut app, Key::Down);
    assert_eq!(cursor_label(&app), Some("Disk (C:)"));
    side_key(&mut app, Key::Left);
    assert_eq!(app.nav_prefs().collapsed, ["drives"]);
    assert_eq!(app.nav.sidebar.head, Some(Section::Storage), "the cursor rests on the folded header");
    assert_eq!(side_labels(&app), ["a", "b", "This PC", "Recycle Bin", "Home", "Debian"]);
    side_key(&mut app, Key::Left);
    assert_eq!(app.nav.sidebar.head, Some(Section::Storage), "Left on a folded header does nothing");
    side_key(&mut app, Key::Down);
    assert_eq!(cursor_label(&app), Some("This PC"));
    side_key(&mut app, Key::Up);
    assert_eq!(app.nav.sidebar.head, Some(Section::Storage), "Up and Down stop on folded headers");
    side_key(&mut app, Key::Up);
    assert_eq!(cursor_label(&app), Some("b"));
    side_key(&mut app, Key::Down);
    side_key(&mut app, Key::Right);
    assert!(app.nav_prefs().collapsed.is_empty());
    assert_eq!(cursor_label(&app), Some("Disk (C:)"), "Right unfolds and steps onto the first item");
    side_key(&mut app, Key::Right);
    assert_eq!(cursor_label(&app), Some("Disk (C:)"), "Right on an item stays put");
    assert_eq!(app.focus, crate::ui::Focus::Sidebar);
    side_key(&mut app, Key::Left);
    side_key(&mut app, Key::Enter);
    assert!(app.nav_prefs().collapsed.is_empty(), "Enter on a folded header unfolds it");
    side_key(&mut app, Key::Left);
    click(header(&app, Section::Storage), &mut app, MouseButton::Left);
    assert_eq!(app.nav.sidebar.head, None, "unfolding with the mouse lets the cursor go back to items");
}

#[test]
fn page_keys_page_through_the_sidebar() {
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1000, 300), Instant::now());
    app.set_places(Arc::new(Places { drives: ('C'..='M').map(drive).collect(), ..Default::default() }));
    app.set_pinned((0..12).map(|n| loc(&format!(r"C:\p{n}"))).collect());
    app.cycle_sidebar_focus();
    side_key(&mut app, Key::Home);
    let n = app.nav.sidebar.items.len();
    side_key(&mut app, Key::PageDown);
    let page = app.nav.sidebar.cursor;
    assert!(page > 1 && page < n - 1, "PageDown moves by a page, not one row or to the end: {page} of {n}");
    let r = app.nav.sidebar.rects[page];
    assert!(r.y >= app.nav.sidebar.list.y && r.bottom() <= app.nav.sidebar.list.bottom() + 0.5, "the new item is in view");
    side_key(&mut app, Key::PageDown);
    assert!(app.nav.sidebar.cursor > page);
    side_key(&mut app, Key::PageUp);
    side_key(&mut app, Key::PageUp);
    assert_eq!(app.nav.sidebar.cursor, 0);
    assert_eq!(app.focus, crate::ui::Focus::Sidebar, "page keys stay in the sidebar");
}

fn labelled_app() -> App {
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (900, 600), Instant::now());
    let mut usb = drive('E');
    usb.label = "Stick (E:)".into();
    usb.removable = true;
    app.set_places(Arc::new(Places { drives: vec![drive('C'), usb], ..Default::default() }));
    app.drain_effects().for_each(drop);
    app
}

fn focus_drive(app: &mut App, letter: char) {
    let at = app.nav.sidebar.items.iter().position(|it| it.section == Section::Storage && it.loc.path() == &FsPath::parse(&format!("{letter}:\\")).unwrap()).unwrap();
    app.focus = Focus::Sidebar;
    app.nav.sidebar.point(at);
}

#[test]
fn f2_on_a_drive_in_the_sidebar_renames_its_label() {
    let mut app = labelled_app();
    focus_drive(&mut app, 'E');
    assert!(app.sidebar_key(Key::F(2), Mods::default(), Instant::now()));
    assert_eq!(app.nav.palette.as_ref().map(|p| p.field.text()), Some("Stick"));
    app.nav.palette.as_mut().unwrap().field.edit.set("Backup");
    app.on_event(&Event::Key { key: Key::Enter, mods: Mods::default(), pressed: true }, Instant::now());
    let set: Vec<(FsPath, String)> = app.drain_effects().filter_map(|e| if let Effect::SetVolumeLabel { drive, label } = e { Some((drive, label)) } else { None }).collect();
    assert_eq!(set, [(FsPath::parse("E:\\").unwrap(), "Backup".to_owned())]);
}

#[test]
fn an_unchanged_label_a_bookmark_or_linux_leave_the_drive_alone() {
    let mut app = labelled_app();
    focus_drive(&mut app, 'E');
    app.sidebar_key(Key::F(2), Mods::default(), Instant::now());
    app.on_event(&Event::Key { key: Key::Enter, mods: Mods::default(), pressed: true }, Instant::now());
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::SetVolumeLabel { .. })), "Enter without a change does nothing");
    app.caps.unix_paths = true;
    focus_drive(&mut app, 'E');
    assert!(!app.sidebar_key(Key::F(2), Mods::default(), Instant::now()), "Linux mounts have no Windows labels to edit here");
    assert!(app.nav.palette.is_none());
}

fn tall_sidebar() -> (App, Instant) {
    let t0 = Instant::now();
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (900, 400), t0);
    app.set_places(Arc::new(Places { drives: ('C'..='Z').map(drive).collect(), ..Default::default() }));
    app.frame(&mut Gfx::new(Mono, 1024), t0);
    app.drain_effects().for_each(drop);
    (app, t0)
}

#[test]
fn a_finger_drag_scrolls_the_sidebar_a_flick_glides_on_and_a_tap_still_opens_the_place() {
    let (mut app, t0) = tall_sidebar();
    let before = app.current_location().clone();
    let list = app.nav.sidebar.list;
    let x = list.x + list.w / 2.0;
    let y = list.bottom() - 20.0;
    let end = app.touch_swipe((x, y), (x, y - 120.0), t0 + Duration::from_secs(1));
    let moved = app.nav.sidebar.scroll.pos;
    assert!((moved - 120.0).abs() <= 1.0, "the sidebar follows the finger: {moved}");
    assert_eq!(app.current_location(), &before, "a drag opens nothing");
    assert!(app.drain_effects().all(|e| !matches!(e, Effect::Provider { .. })));
    app.touch_flick(end, |a| a.nav.sidebar.scroll.pos);
    let r = *app.nav.sidebar.rects.iter().find(|r| r.y >= list.y && r.bottom() <= list.bottom() && r.y > list.y + 40.0).unwrap();
    let at = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    assert!(matches!(app.hit(at.0, at.1), Hit::Side(_)));
    app.touch_tap(at, end + Duration::from_secs(10));
    assert_ne!(app.current_location(), &before, "a tap opens the place like a click");
}

#[test]
fn a_mouse_drag_in_the_sidebar_does_not_scroll_it_and_the_wheel_keeps_its_step() {
    let (mut app, t0) = tall_sidebar();
    let list = app.nav.sidebar.list;
    let (x, y) = (list.x + list.w / 2.0, list.bottom() - 20.0);
    let end = app.touch_swipe((x, y), (x, y - 120.0), t0 + Duration::from_secs(1));
    assert!(app.nav.sidebar.scroll.pos > 100.0);
    app.nav.sidebar.scroll.snap(0.0);
    app.layout();
    let t = end + Duration::from_secs(10);
    app.on_event(&Event::Pointer { touch: false }, t);
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, t);
    app.on_event(&Event::MouseMove { x, y: y - 120.0 }, t);
    app.on_event(&Event::MouseUp { x, y: y - 120.0, button: MouseButton::Left }, t);
    assert_eq!(app.nav.sidebar.scroll, crate::ui::Glide::default(), "a mouse drag does not pan");
    app.on_event(&Event::MouseMove { x, y }, t);
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, t);
    let step = 3.0 * (ROW_H + ROW_GAP).round();
    assert_eq!(app.nav.sidebar.scroll.target, step, "the wheel still moves three rows after a touch pan");
}

#[test]
fn files_held_at_the_sidebar_edges_scroll_it_towards_that_edge() {
    use crate::ui::ops::{drop_effect, DragEvent};
    let (mut app, t0) = tall_sidebar();
    let list = app.nav.sidebar.list;
    let x = list.x + list.w / 2.0;
    let allowed = drop_effect::COPY | drop_effect::MOVE;
    app.drag(&DragEvent::Enter { paths: vec![FsPath::parse(r"D:\in\f.txt").unwrap()], x, y: list.bottom() - 3.0, mods: Default::default(), allowed, right: false }, t0);
    app.frame(&mut Gfx::new(Mono, 1024), t0);
    app.frame(&mut Gfx::new(Mono, 1024), t0 + Duration::from_millis(100));
    let down = app.nav.sidebar.scroll.target;
    assert!(down > 0.0);
    app.drag(&DragEvent::Over { x, y: list.y + 3.0, mods: Default::default(), allowed }, t0 + Duration::from_millis(110));
    app.frame(&mut Gfx::new(Mono, 1024), t0 + Duration::from_millis(200));
    assert!(app.nav.sidebar.scroll.target < down);
}
