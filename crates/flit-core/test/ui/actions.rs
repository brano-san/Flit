use super::*;
use crate::listing::{DirSnapshot, Listing, Meta};
use crate::sort::{self, CaseMode, SortKeys};
use crate::text::tests::Mono;
use crate::text::Gfx;
use crate::ui::{Persisted, Places};
use std::sync::Arc;
use std::time::Duration;

const SECTION_9: &[(&str, &[(&str, &str)])] = &[
    (
        "Quick",
        &[
            ("Toggle Subfolders", ""),
            ("Toggle Inspector", "Space"),
            ("Split Right", "Ctrl+Shift+S"),
            ("Split Bottom", "Ctrl+S"),
            ("Open New Tab", "Ctrl+T"),
            ("Close Tab", "MouseMiddle, Ctrl+W, Ctrl+F4"),
            ("Options", "Ctrl+,"),
            ("Open File Explorer", ""),
            ("Open Console", ""),
            ("Toggle File Extension", ""),
            ("Toggle Hidden Files", "Ctrl+H"),
            ("Toggle System Files", ""),
        ],
    ),
    (
        "Folder",
        &[
            ("Activate", "Enter, KeypadEnter"),
            ("Toggle File Cursor Selection", "Ctrl+Space"),
            ("Open In New Tab", "Ctrl+Enter"),
            ("Open In Right Split", "Ctrl+Shift+Enter"),
            ("Open In Bottom Split", ""),
            ("Open In New Window", ""),
            ("Open In Tree", "MouseLeft, Right, Num+"),
            ("Close In Tree", "MouseLeft, Left, Num-"),
            ("Open All In Tree", "Shift+MouseLeft, Shift+Right, Num*"),
            ("Close All In Tree", "Shift+MouseLeft, Shift+Left"),
            ("Copy", "Ctrl+C, Ctrl+Insert"),
            ("Cut", "Ctrl+X"),
            ("Paste", "Ctrl+V, Shift+Insert"),
            ("Paste Shortcut", ""),
            ("Copy Files To Previous Panel", ""),
            ("Copy Files To Next Panel", "Ctrl+F6"),
            ("Move Files To Previous Panel", ""),
            ("Move Files To Next Panel", "Shift+F6"),
            ("Move to Recycle Bin", "Delete"),
            ("Delete", "Shift+Delete"),
            ("Duplicate", ""),
            ("Rename", "F2"),
            ("Batch Rename", ""),
            ("Inspect", "Alt+Enter, Alt+KeypadEnter"),
            ("Restore", ""),
            ("Copy As Path", "Ctrl+Shift+C"),
            ("Copy As Path (Smart)", ""),
            ("Create File", ""),
            ("Create Folder", "Ctrl+Shift+N"),
            ("Open Relative Path", "Ctrl+Shift+E"),
            ("Open Relative Path In Tab", "MouseMiddle"),
            ("Open Containing Path", ""),
            ("Open Containing Path In Tab", "MouseMiddle"),
            ("Cycle Folders Sort Order", ""),
            ("Toggle Folders", ""),
            ("Toggle Files", ""),
            ("Open Address Bar", "Ctrl+L, Alt+D"),
            ("Size All Columns To Fit", "Ctrl+Num+"),
            ("Filter", "Ctrl+F, Ctrl+E, F3"),
            ("Search In Subfolders", "Ctrl+Shift+F"),
            ("Refresh Folder Stats", "Alt+R"),
            ("Refresh", "Ctrl+R, F5"),
            ("Back To Folder", "MouseX1, Alt+Left, Backspace"),
            ("Forward To Folder", "MouseX2, Alt+Right"),
            ("Up To Folder", "Alt+Up"),
            ("Empty Recycle Bin", ""),
            ("Restore Recycle Bin Items", ""),
            ("Cycle Folder View", ""),
            ("Toggle Folder Bookmark", ""),
            ("Open Folder Dropdown", "Alt+Down"),
            ("Open Left Folder Dropdown", "Alt+Left"),
            ("Open Right Folder Dropdown", "Alt+Right"),
            ("Open Types Dropdown", "Alt+T"),
            ("Split file…", ""),
            ("Join parts…", ""),
            ("Replace duplicates with hard links…", ""),
            ("File metadata…", ""),
            ("Space map", ""),
            ("What changed on this disk…", ""),
        ],
    ),
    (
        "View",
        &[
            ("Zoom In Content", "Ctrl+MouseWheelUp, Ctrl+=, Ctrl+Shift+="),
            ("Zoom Out Content", "Ctrl+MouseWheelDown, Ctrl+-, Ctrl+Num-"),
            ("Reset Content Zoom", "Ctrl+0"),
            ("View Details", "Ctrl+Shift+6"),
            ("View Tree", "Ctrl+Shift+7"),
            ("View List", "Ctrl+Shift+5"),
            ("View Medium Icons", "Ctrl+Shift+3"),
            ("View Large Icons", "Ctrl+Shift+2"),
            ("View XL Icons", "Ctrl+Shift+1"),
        ],
    ),
    (
        "Sort",
        &[
            ("Sort By Name", ""),
            ("Sort By Size", ""),
            ("Sort By Date Created", ""),
            ("Sort By Date Modified", ""),
            ("Sort By Date Accessed", ""),
            ("Sort By Date Deleted", ""),
            ("Sort By Total Items", ""),
            ("Sort By Folders", ""),
            ("Sort By Files", ""),
            ("Sort By Type", ""),
            ("Sort By Original Location", ""),
            ("Sort By Free Space", ""),
            ("Sort By File System", ""),
            ("Sort By Percent Full", ""),
            ("Sort By Volume Usage", ""),
            ("Sort By Folder Usage", ""),
        ],
    ),
    (
        "Group By",
        &[
            ("Clear Grouping", ""),
            ("Group By Name", ""),
            ("Group By Size", ""),
            ("Group By Date Created", ""),
            ("Group By Date Modified", ""),
            ("Group By Date Accessed", ""),
            ("Group By Date Deleted", ""),
            ("Group By Total Items", ""),
            ("Group By Type", ""),
            ("Group By Original Location", ""),
            ("Group By Free Space", ""),
            ("Group By File System", ""),
            ("Group By Percent Full", ""),
            ("Group By Volume Usage", ""),
            ("Group By Folder Usage", ""),
            ("Collapse All Groups", ""),
            ("Expand All Groups", ""),
        ],
    ),
    (
        "Inspector",
        &[
            ("Toggle Inspector Details", "Ctrl+I"),
            ("Toggle Inspector Layout", "Shift+Space"),
            ("Increase Contents Size", "Ctrl+MouseWheelUp"),
            ("Decrease Inspector Contents Size", "Ctrl+MouseWheelDown"),
            ("Toggle Inspector Word Wrap", ""),
            ("Toggle Inspector Line Numbers", ""),
            ("Toggle Inspector Whitespace", ""),
            ("Filter Inspector Content", ""),
            ("Toggle Inspector Image Grid", ""),
            ("Toggle inspector image scale", ""),
        ],
    ),
    ("Panels", &[("Select Next Panel", "Tab"), ("Select Previous Panel", "Shift+Tab"), ("Select Left Panel", ""), ("Select Right Panel", ""), ("Select Panel Above", ""), ("Select Panel Below", ""), ("Even Panel Siblings", ""), ("Even All Panels", "")]),
    (
        "Tabs",
        &[
            ("Duplicate Tab", ""),
            ("Duplicate Tab To New Window", "Ctrl+N"),
            ("Shift Tab Left", "Ctrl+Shift+PageUp"),
            ("Shift Tab Right", "Ctrl+Shift+PageDown"),
            ("Close Other Tabs", ""),
            ("Close Left Tabs", ""),
            ("Close Right Tabs", ""),
            ("Close All Tabs", "Ctrl+Shift+W"),
            ("Reopen Closed Tab", "Ctrl+Shift+T"),
            ("Select Next Tab", "Ctrl+Tab"),
            ("Select Previous Tab", "Ctrl+Shift+Tab"),
            ("Select 1st Tab", "Ctrl+1, Ctrl+Keypad1"),
            ("Select 2nd Tab", "Ctrl+2, Ctrl+Keypad2"),
            ("Select 3rd Tab", "Ctrl+3, Ctrl+Keypad3"),
            ("Select 4th Tab", "Ctrl+4, Ctrl+Keypad4"),
            ("Select 5th Tab", "Ctrl+5, Ctrl+Keypad5"),
            ("Select 6th Tab", "Ctrl+6, Ctrl+Keypad6"),
            ("Select 7th Tab", "Ctrl+7, Ctrl+Keypad7"),
            ("Select 8th Tab", "Ctrl+8, Ctrl+Keypad8"),
            ("Select Last Tab", "Ctrl+9, Ctrl+Keypad9"),
            ("Tab Menu", "MouseRight, Ctrl+Shift+Down"),
            ("Search Tabs", "Ctrl+Shift+A"),
        ],
    ),
    ("Go To", &[("GoTo Select In Panel", "Ctrl+Enter"), ("GoTo Move Back", "MouseX1, Alt+Left"), ("GoTo Move Forward", "MouseX2, Alt+Right"), ("GoTo Move Up", "Alt+Up")]),
    (
        "Misc",
        &[
            ("Create Config", ""),
            ("Open Config", ""),
            ("Menu", "F10"),
            ("Toggle Quick Access", "Ctrl+B"),
            ("Filter Quick Access", "Alt+F"),
            ("GoTo", "Ctrl+P, F4"),
            ("Commands", "Ctrl+Shift+P"),
            ("Context Menu", "Shift+F10, Menu"),
            ("Quick Commands", "MouseMiddle"),
            ("Clear Bookmarks", ""),
            ("Clear Recents", ""),
            ("Clear Folder Views", ""),
            ("Save Layout", ""),
            ("Load Layout", ""),
            ("Minimize Window", "Alt+M"),
            ("Toggle Fullscreen", "F11"),
            ("Close Window", "Alt+F4"),
        ],
    ),
    ("Options", &[("Increase Font Size", "Alt+MouseWheelUp, Ctrl+Alt+="), ("Decrease Font Size", "Alt+MouseWheelDown, Ctrl+Alt+-"), ("Reset Font Size", "Ctrl+Alt+0"), ("Increase Spacing", "Shift+Alt+MouseWheelUp"), ("Decrease Spacing", "Shift+Alt+MouseWheelDown")]),
    ("Rename", &[("Insert Incremental ID", ""), ("Insert Current Date", ""), ("Insert File Create Date", ""), ("Insert File Last Modified Date", ""), ("Rename Previous File", "Shift+Tab"), ("Rename Next File", "Tab")]),
    (
        "Text",
        &[
            ("Move Left", "Left"),
            ("Extend Left", "Shift+Left"),
            ("Move Right", "Right"),
            ("Extend Right", "Shift+Right"),
            ("Move Left By Word", "Ctrl+Left"),
            ("Extend Left By Word", "Ctrl+Shift+Left"),
            ("Move Right By Word", "Ctrl+Right"),
            ("Extend Right By Word", "Ctrl+Shift+Right"),
            ("Move Home", "Home"),
            ("Extend Home", "Shift+Home"),
            ("Move End", "End"),
            ("Extend End", "Shift+End"),
            ("Delete Left", "Backspace, Shift+Backspace"),
            ("Delete Left By Word", "Ctrl+Backspace"),
            ("Delete Right", "Delete"),
            ("Delete Right By Word", "Ctrl+Delete"),
            ("Select All", "Ctrl+A"),
            ("Copy", "Ctrl+C, Ctrl+Insert"),
            ("Cut", "Ctrl+X, Shift+Delete"),
            ("Paste", "Ctrl+V, Shift+Insert"),
            ("Uppercase", ""),
            ("Lowercase", ""),
            ("Autocomplete", "Tab"),
            ("Undo", "Ctrl+Z"),
            ("Redo", "Ctrl+Shift+Z, Ctrl+Y"),
        ],
    ),
    (
        "Scroll",
        &[
            ("Select Previous", "Up"),
            ("Select Next", "Down"),
            ("Select Left", "Left"),
            ("Select Right", "Right"),
            ("Select First", "Home"),
            ("Select Last", "End"),
            ("Scroll Select Up", "PageUp, Ctrl+U"),
            ("Scroll Select Down", "PageDown, Ctrl+D"),
            ("Center Camera", ""),
            ("Move File Cursor To Previous", "Ctrl+Up, Ctrl+K"),
            ("Move File Cursor To Next", "Ctrl+Down, Ctrl+J"),
            ("Move File Cursor Left", "Ctrl+Left"),
            ("Move File Cursor Right", "Ctrl+Right"),
            ("Move File Cursor To First", "Ctrl+Home"),
            ("Move File Cursor To Last", "Ctrl+End"),
            ("Scroll File Cursor Up", "Ctrl+PageUp"),
            ("Scroll File Cursor Down", "Ctrl+PageDown"),
            ("Extend Select Previous", "Shift+Up"),
            ("Extend Select Next", "Shift+Down"),
            ("Extend Select Left", "Shift+Left"),
            ("Extend Select Right", "Shift+Right"),
            ("Extend Select First", "Shift+Home"),
            ("Extend Select Last", "Shift+End"),
            ("Scroll Extend Select Up", "Ctrl+Shift+U, Shift+PageUp"),
            ("Scroll Extend Select Down", "Ctrl+Shift+D, Shift+PageDown"),
            ("Select All", "Ctrl+A"),
        ],
    ),
];

const GROUP_NAMES: [(Group, &str); 14] = [
    (Group::Quick, "Quick"),
    (Group::Folder, "Folder"),
    (Group::View, "View"),
    (Group::Sort, "Sort"),
    (Group::GroupBy, "Group By"),
    (Group::Inspector, "Inspector"),
    (Group::Panels, "Panels"),
    (Group::Tabs, "Tabs"),
    (Group::GoTo, "Go To"),
    (Group::Misc, "Misc"),
    (Group::Options, "Options"),
    (Group::Rename, "Rename"),
    (Group::Text, "Text"),
    (Group::Scroll, "Scroll"),
];

#[test]
fn the_registry_holds_every_command_of_section_9_with_its_group_and_shortcuts() {
    assert_eq!(SECTION_9.len(), GROUP_NAMES.len());
    for ((name, rows), (group, title)) in SECTION_9.iter().zip(GROUP_NAMES) {
        assert_eq!(*name, title);
        assert_eq!(group.title().en(), title);
        assert_eq!(Group::ALL.iter().position(|&g| g == group), GROUP_NAMES.iter().position(|&(g, _)| g == group), "{title} keeps its place");
        let ours: Vec<&Action> = ACTIONS.iter().filter(|a| a.group == group).collect();
        assert_eq!(ours.len(), rows.len(), "{title}: {:?}", ours.iter().map(|a| a.title.en()).collect::<Vec<_>>());
        for (a, (name, keys)) in ours.iter().zip(rows.iter()) {
            assert_eq!(a.title.en(), *name, "{title}");
            assert_eq!(keys_text(a), *keys, "{title} / {name}");
            assert!(!a.desc.en().is_empty() && a.desc.en().ends_with(['.', '!']), "{name}");
        }
    }
    assert!(ACTIONS.iter().filter(|a| a.group == Group::Flit).all(|a| a.rebindable()), "Flit-only commands live in the main context");
    assert_eq!(Group::ALL.last(), Some(&Group::Flit), "the Flit group comes after Scroll");
}

#[test]
fn defaults_never_use_a_bare_character_key() {
    for a in ACTIONS {
        for c in a.keys {
            let bare = matches!(c.key, Key::Char(_)) && !c.mods.ctrl && !c.mods.alt;
            assert!(!bare, "{} uses {}", a.id, chord_text(c));
        }
    }
}

#[test]
fn a_shortcut_belongs_to_one_command_per_context() {
    let mut seen: Vec<(Ctx, Chord, &str)> = Vec::new();
    for a in ACTIONS {
        for &c in a.keys {
            if let Some((_, _, other)) = seen.iter().find(|(x, k, _)| *x == a.ctx && *k == c) {
                panic!("{} and {} share {} in {:?}", other, a.id, chord_text(&c), a.ctx);
            }
            seen.push((a.ctx, c, a.id));
        }
        if a.rebindable() {
            for c in a.keys {
                assert_eq!(find(c.key, c.mods).map(|f| f.id), Some(a.id), "{}", chord_text(c));
            }
        }
    }
    let mut ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), ACTIONS.len());
    let shared = |c: Chord| ACTIONS.iter().filter(|a| a.keys.contains(&c)).map(|a| a.ctx).collect::<Vec<_>>();
    assert_eq!(shared(alt(Key::Left)), [Ctx::Main, Ctx::Dropdown, Ctx::GoTo]);
    assert_eq!(shared(key(Key::Tab)), [Ctx::Main, Ctx::Rename, Ctx::Field]);
    assert_eq!(find(Key::Char('N'), Mods { ctrl: true, shift: false, alt: true }).map(|a| a.id), None, "AltGr is not Ctrl");
}

#[test]
fn unavailable_commands_keep_their_keys_but_do_nothing() {
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt"]);
    for a in ACTIONS.iter().filter(|a| a.run.is_none()) {
        assert!(!app.available(a.id), "{}", a.id);
        assert!(!app.run_action(a.id, Instant::now()), "{}", a.id);
        assert!(a.ctx != Ctx::Main, "every command of the main context runs: {}", a.id);
    }
    press(&mut app, ctrl(Key::Char('E')));
    assert!(!app.search_active(), "Ctrl+E focuses the filter box, not the search");
    assert_eq!(app.focus, crate::ui::Focus::Filter);
    assert!(!app.tab().subfolders);
    press(&mut app, key(Key::Escape));
    app.focus = crate::ui::Focus::List;
    press(&mut app, key(Key::F(4)));
    assert!(app.go_open(), "F4 opens GoTo");
}

#[test]
fn search_filter_and_address_follow_section_9() {
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt"]);
    press(&mut app, ctrl_shift(Key::Char('F')));
    assert!(!app.search_active(), "Ctrl+Shift+F filters below instead of opening the search window");
    assert_eq!(app.focus, crate::ui::Focus::Filter);
    assert!(app.tab().view_spec.deep);
    press(&mut app, key(Key::Escape));
    assert!(!app.tab().view_spec.deep, "Escape returns to the folder itself");
    app.focus = crate::ui::Focus::List;
    for c in [key(Key::F(3)), ctrl(Key::Char('F')), ctrl(Key::Char('E'))] {
        press(&mut app, c);
        assert_eq!(app.focus, crate::ui::Focus::Filter, "{}", chord_text(&c));
        press(&mut app, key(Key::Escape));
        app.focus = crate::ui::Focus::List;
    }
    for c in [ctrl(Key::Char('L')), alt(Key::Char('D'))] {
        press(&mut app, c);
        assert!(app.go_open(), "{}", chord_text(&c));
        press(&mut app, key(Key::Escape));
    }
}

#[test]
fn escape_in_the_list_clears_the_selection_and_then_ends_the_subfolder_filter() {
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt"]);
    let selected = |app: &App| app.tab().view.as_ref().unwrap().selected_count();
    press(&mut app, ctrl(Key::Char('F')));
    app.filter_insert("a.");
    for c in [key(Key::Enter), key(Key::Escape), key(Key::Escape)] {
        press(&mut app, c);
    }
    assert!(app.tab().filter.is_some(), "an ordinary filter stays until its own field closes it");
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt"]);
    press(&mut app, ctrl_shift(Key::Char('F')));
    app.filter_insert("a.");
    press(&mut app, key(Key::Enter));
    assert_eq!((app.focus, selected(&app)), (crate::ui::Focus::List, 1));
    press(&mut app, key(Key::Escape));
    assert!(app.tab().view_spec.deep && selected(&app) == 0, "the first Escape clears the selection");
    press(&mut app, key(Key::Escape));
    assert!(!app.tab().view_spec.deep && app.tab().filter.is_none(), "the second returns the normal list");
}

#[test]
fn tab_cycles_panels_only_while_the_list_has_focus() {
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt"]);
    assert!(app.run_action("panel.split_right", Instant::now()));
    let first = app.tabs.panels.active;
    app.focus = crate::ui::Focus::List;
    press(&mut app, key(Key::Tab));
    assert_ne!(app.tabs.panels.active, first, "Tab moves to the next panel");
    press(&mut app, shift(Key::Tab));
    assert_eq!(app.tabs.panels.active, first, "Shift+Tab comes back");
    press(&mut app, ctrl(Key::Char('F')));
    press(&mut app, key(Key::Tab));
    assert_eq!(app.tabs.panels.active, first, "in a text field Tab never changes the panel");
}

#[test]
fn new_commands_work_on_the_list() {
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt", "c.txt"]);
    press(&mut app, key(Key::Down));
    press(&mut app, ctrl(Key::Char('J')));
    let v = app.tab().view.as_ref().unwrap();
    assert_eq!((v.focus, v.selected_count()), (Some(1), 1), "Ctrl+J moves the cursor without selecting");
    press(&mut app, ctrl(Key::Space));
    assert_eq!(app.tab().view.as_ref().unwrap().selected_count(), 2);
    press(&mut app, ctrl(Key::Char('A')));
    assert_eq!(app.tab().view.as_ref().unwrap().selected_count(), 3);
    app.drain_effects().for_each(drop);
    assert!(app.run_action("item.copy_path_smart", Instant::now()));
    let copied: Vec<String> = app.drain_effects().filter_map(|e| if let Effect::SetClipboard(s) = e { Some(s) } else { None }).collect();
    assert_eq!(copied, vec![[r"C:\Work\a.txt", r"C:\Work\b.txt", r"C:\Work\c.txt"].join("\r\n")]);
    assert_eq!(smart_quote(r"C:\My Files"), r#""C:\My Files""#);
    assert_eq!(smart_quote(r"C:\Work"), r"C:\Work");
    let scale = app.ui_scale();
    assert!(app.run_action("font.increase", Instant::now()));
    assert_eq!(app.ui_scale(), scale + 10);
    assert!(app.run_action("font.decrease", Instant::now()));
    assert!(app.run_action("font.decrease", Instant::now()));
    assert_eq!(app.ui_scale(), scale - 10);
    assert!(app.run_action("font.reset", Instant::now()));
    assert_eq!(app.ui_scale(), 100);
    let folders = app.tab().view_spec.sort.folders;
    for _ in 0..4 {
        app.run_action("view.sort.cycle_folders", Instant::now());
    }
    assert_eq!(app.tab().view_spec.sort.folders, folders, "four steps go round");
}

#[test]
fn tabs_shift_and_get_selected_by_number() {
    let mut app = crate::ui::harness::app(&["a.txt"]);
    for _ in 0..3 {
        app.run_action("tab.duplicate", Instant::now());
    }
    assert_eq!(app.tabs().len(), 4);
    press(&mut app, ctrl(Key::Char('2')));
    assert_eq!(app.tabs.cur, 1);
    press(&mut app, ctrl(Key::Char('9')));
    assert_eq!(app.tabs.cur, 3);
    let id = app.tab().id;
    press(&mut app, ctrl_shift(Key::PageUp));
    assert_eq!((app.tabs.cur, app.tab().id), (2, id));
    press(&mut app, ctrl_shift(Key::PageDown));
    press(&mut app, ctrl_shift(Key::PageDown));
    assert_eq!((app.tabs.cur, app.tab().id), (3, id), "the last tab stays last");
    press(&mut app, ctrl(Key::Char('8')));
    assert_eq!(app.tabs.cur, 3, "a missing tab is not selected");
}

#[test]
fn renamed_ids_lead_to_current_commands() {
    for (old, new) in RENAMED {
        assert!(index(old).is_none(), "{old}");
        assert!(index(new).is_some(), "{new}");
        assert_eq!(renamed(old), *new);
    }
    assert_eq!(renamed("file.copy"), "file.copy");
}

#[test]
fn every_action_runs_headless() {
    for a in ACTIONS {
        let now = Instant::now();
        let mut app = App::new(Persisted { path: Location::parse(r"C:\x").unwrap(), ..Default::default() }, Vec::new(), 0, false, 1.0, (900, 500), now);
        app.set_places(Arc::new(Places::default()));
        let t = app.tab();
        let mut listing = Listing::default();
        let mut keys = SortKeys::new(CaseMode::Insensitive);
        for n in ["a.txt", "b.txt"] {
            let i = listing.push(n.as_bytes(), Meta::default());
            keys.push(listing.name(i));
        }
        let mut order = Vec::new();
        sort::sort(&listing, &keys, t.view_spec, &mut order);
        let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view: t.view_spec, done: true, error: None, elapsed: Duration::ZERO };
        t.slot.publish(Arc::new(snap));
        app.poll();
        if let Some(run) = a.run {
            run(&mut app, now);
        }
        app.frame(&mut Gfx::new(Mono, 1024), now);
        assert!(!app.tabs().is_empty(), "{}", a.id);
    }
}

fn launched(app: &mut App) -> Vec<crate::provider::Launch> {
    app.drain_effects().filter_map(|e| if let Effect::Provider { req: crate::provider::ProviderRequest::Launch { launch, .. }, .. } = e { Some(launch) } else { None }).collect()
}

fn press(app: &mut App, c: Chord) {
    app.on_event(&crate::input::Event::Key { key: c.key, mods: c.mods, pressed: true }, Instant::now());
}

fn bare_app() -> App {
    let mut app = App::new(Persisted { path: Location::parse(r"C:\x").unwrap(), ..Default::default() }, Vec::new(), 0, false, 1.0, (900, 500), Instant::now());
    app.drain_effects().for_each(drop);
    app
}

#[test]
fn help_and_log_shortcuts_open_the_documentation_the_log_file_and_its_folder() {
    use crate::path::FsPath;
    use crate::provider::{Launch, ProviderRequest};
    let mut app = bare_app();
    press(&mut app, key(Key::F(1)));
    assert_eq!(launched(&mut app), [Launch::Run { program: "https://github.com/brano-san/Flit#readme".into(), args: String::new(), dir: None }]);
    press(&mut app, ctrl(Key::Char('.')));
    assert!(app.drain_effects().all(|e| !matches!(e, Effect::Provider { req: ProviderRequest::Open { .. }, .. })), "no log folder, nothing opens");
    assert_eq!(app.tab().status_text(), Some("Flit has no log folder in this session"));
    app.about.logs = FsPath::parse(r"C:\Users\me\AppData\Local\Flit\logs");
    press(&mut app, ctrl(Key::Char('.')));
    let opened: Vec<FsPath> = app.drain_effects().filter_map(|e| if let Effect::Provider { req: ProviderRequest::Open { path, .. }, .. } = e { Some(path) } else { None }).collect();
    assert_eq!(opened, [FsPath::parse(r"C:\Users\me\AppData\Local\Flit\logs\flit.log").unwrap()]);
    press(&mut app, ctrl_shift(Key::Char('.')));
    assert_eq!((app.tabs().len(), app.current_location().display().into_owned()), (2, r"C:\Users\me\AppData\Local\Flit\logs".to_owned()));
    for (id, url) in super::super::settings_page::LINKS {
        assert!(app.run_action(id, Instant::now()), "{id}");
        assert_eq!(launched(&mut app), [Launch::Run { program: url.into(), args: String::new(), dir: None }], "{id}");
        assert!(url.starts_with("https://github.com/brano-san/Flit"), "{url}");
    }
}

#[test]
fn shell_folders_flit_cannot_show_go_to_file_explorer_with_a_note() {
    use crate::provider::Launch;
    let mut app = bare_app();
    let open = crate::open::Open { paths: vec![b"shell:ControlPanelFolder".to_vec()], ..Default::default() };
    app.open(&open, &|_| None, Instant::now());
    assert_eq!(launched(&mut app), [Launch::Run { program: "explorer.exe".into(), args: "\"shell:ControlPanelFolder\"".into(), dir: None }]);
    assert_eq!(app.tab().status_text(), Some("Flit cannot show shell:ControlPanelFolder, so it opens in File Explorer"));
    assert_eq!(app.tabs().len(), 1);
    let known = crate::open::Open { paths: vec![b"shell:Downloads".to_vec()], ..Default::default() };
    app.open(&known, &|_| Location::parse(r"C:\Users\me\Downloads"), Instant::now());
    assert!(launched(&mut app).is_empty(), "folders with a file system path still open in Flit");
    let smuggled = crate::open::Open { paths: vec![br#"shell:x" "C:\evil.exe"#.to_vec()], ..Default::default() };
    app.open(&smuggled, &|_| None, Instant::now());
    assert!(launched(&mut app).is_empty(), "a quote cannot add arguments to File Explorer");
}

#[test]
fn open_containing_path_asks_the_provider_and_follows_the_answer() {
    let mut app = crate::ui::harness::app(&["a.lnk", "b.txt"]);
    app.drain_effects().for_each(drop);
    assert!(app.run_action("item.open_containing", Instant::now()));
    assert!(app.drain_effects().all(|e| !matches!(e, Effect::Provider { .. })), "nothing is selected");
    press(&mut app, key(Key::Down));
    app.drain_effects().for_each(drop);
    assert!(app.run_action("item.open_containing_tab", Instant::now()));
    let launched = app.drain_effects().find_map(|e| match e {
        Effect::Provider { req: crate::provider::ProviderRequest::Launch { launch: crate::provider::Launch::Reveal { item, new_tab }, .. }, .. } => Some((item.display().into_owned(), new_tab)),
        _ => None,
    });
    assert_eq!(launched, Some((r"C:\Work\a.lnk".to_owned(), true)));
    let tab = app.tab().id;
    app.on_provider_event(crate::provider::ProviderEvent::Reveal { tab, path: crate::path::FsPath::parse(r"D:\real\target.txt").unwrap(), new_tab: true }, Instant::now());
    assert_eq!(app.tabs().len(), 2);
    assert_eq!(app.current_location().path().display(), r"D:\real");
}

#[test]
fn without_a_command_bar_its_commands_stay_on_keys_and_in_the_palette() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    assert_eq!(a.layout.header.y, a.layout.toolbar.bottom(), "the file list starts right under the navigation row");
    for id in ["toolbar.toggle", "toolbar.customize", "toolbar.reset"] {
        assert!(index(id).is_none(), "{id}");
    }
    for (id, keys) in [("file.cut", "Ctrl+X"), ("file.copy", "Ctrl+C"), ("file.paste", "Ctrl+V"), ("file.new_folder", "Ctrl+Shift+N")] {
        assert_eq!(a.settings.keymap.first_text(id).as_deref(), Some(keys), "{id}");
    }
    a.open_palette();
    let ids: Vec<&str> = a.nav.palette.as_ref().unwrap().ids.iter().map(|&i| ACTIONS[i].id).collect();
    for id in ["file.cut", "file.copy", "file.paste", "file.new_folder", "file.share", "item.properties", "inspector.toggle"] {
        assert!(ids.contains(&id), "{id} not in the palette");
    }
}

fn typed_chars(app: &mut App, s: &str) {
    for ch in s.chars() {
        app.on_event(&crate::input::Event::Char(ch), Instant::now());
    }
}

#[test]
fn undo_and_redo_chords_in_the_filter_edit_the_text_and_never_the_files() {
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt"]);
    press(&mut app, ctrl(Key::Char('F')));
    typed_chars(&mut app, "abc");
    let text = |app: &App| app.tab().filter.as_ref().unwrap().text().to_owned();
    assert_eq!(text(&app), "abc");
    press(&mut app, ctrl(Key::Char('Z')));
    assert_eq!(text(&app), "", "typing is one undo step");
    assert_eq!(app.tab().status_text(), None, "no file-level undo ran");
    press(&mut app, ctrl(Key::Char('Y')));
    assert_eq!(text(&app), "abc");
    press(&mut app, ctrl(Key::Char('Z')));
    press(&mut app, ctrl_shift(Key::Char('Z')));
    assert_eq!(text(&app), "abc");
    press(&mut app, ctrl(Key::Char('Z')));
    press(&mut app, ctrl(Key::Char('Z')));
    assert_eq!(app.tab().status_text(), None, "an empty text history swallows the chord too");
    assert_eq!(app.focus, crate::ui::Focus::Filter);
}

#[test]
fn copy_and_cut_without_a_selection_leave_the_clipboard_alone() {
    let mut app = crate::ui::harness::app(&["a.txt", "b.txt"]);
    press(&mut app, ctrl(Key::Char('F')));
    app.drain_effects().for_each(drop);
    press(&mut app, ctrl(Key::Char('C')));
    press(&mut app, ctrl(Key::Char('X')));
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::SetClipboard(_))));
    typed_chars(&mut app, "ab");
    press(&mut app, ctrl(Key::Char('A')));
    press(&mut app, ctrl(Key::Char('C')));
    assert!(app.drain_effects().any(|e| matches!(e, Effect::SetClipboard(s) if s == "ab")));
}

#[test]
fn backspace_goes_back_and_alt_up_goes_up() {
    let mut app = crate::ui::harness::app(&["a.txt"]);
    app.navigate(Location::parse(r"C:\Other\Deep").unwrap(), Instant::now());
    press(&mut app, key(Key::Backspace));
    assert_eq!(app.current_location().display(), r"C:\Work", "Backspace returns to the previous folder");
    press(&mut app, alt(Key::Up));
    assert_eq!(app.current_location().display(), r"C:\");
    for unix in [false, true] {
        let k = crate::ui::keymap::defaults_for(unix);
        assert_eq!(k.owner(key(Key::Backspace)).map(|i| ACTIONS[i].id), Some("nav.back"), "unix {unix}");
    }
}

#[test]
fn view_shortcuts_follow_explorer_order() {
    let mut app = crate::ui::harness::app(&["a.txt"]);
    for (digit, zoom) in [('1', ZOOM_XL), ('2', ZOOM_LARGE), ('3', ZOOM_ICONS), ('5', ZOOM_LIST), ('6', ZOOM_DETAILS), ('7', ZOOM_TREE)] {
        press(&mut app, ctrl_shift(Key::Char(digit)));
        assert_eq!(app.tab().zoom, zoom, "Ctrl+Shift+{digit}");
    }
    let unix = crate::ui::keymap::defaults_for(true);
    for (c, id) in [(ctrl(c('1')), "view.layout.icons_m"), (ctrl(c('2')), "view.layout.list"), (ctrl(c('3')), "view.layout.details"), (ctrl_shift(c('6')), "view.layout.details")] {
        assert_eq!(unix.owner(c).map(|i| ACTIONS[i].id), Some(id), "{}", chord_text(&c));
    }
}

#[test]
fn ctrl_plus_minus_and_zero_size_items_and_leave_the_font_alone() {
    let mut app = crate::ui::harness::app(&["a.txt"]);
    let scale = app.ui_scale();
    press(&mut app, ctrl_shift(c('3')));
    press(&mut app, ctrl(c('=')));
    assert_eq!(app.tab().zoom, ZOOM_ICONS + 5, "Ctrl+= is Ctrl+Plus");
    press(&mut app, ctrl_shift(c('=')));
    assert_eq!(app.tab().zoom, ZOOM_ICONS + 10);
    press(&mut app, ctrl(c('-')));
    assert_eq!(app.tab().zoom, ZOOM_ICONS + 5);
    press(&mut app, ctrl(Key::NumMinus));
    assert_eq!(app.tab().zoom, ZOOM_ICONS);
    press(&mut app, ctrl_shift(c('1')));
    press(&mut app, ctrl(c('0')));
    assert_eq!(app.tab().zoom, ZOOM_ICONS, "Ctrl+0 brings icons back to the default size");
    press(&mut app, ctrl_shift(c('6')));
    press(&mut app, ctrl(c('0')));
    assert_eq!(app.tab().zoom, ZOOM_DETAILS, "Ctrl+0 keeps Details");
    assert_eq!(app.ui_scale(), scale);
    assert_eq!(index("view.columns.fit").map(|i| app.settings.keymap.keys(i).to_vec()), Some(vec![ctrl(Key::NumPlus)]));
}

#[test]
fn ctrl_home_end_and_page_keys_move_the_cursor_without_selecting() {
    let names: Vec<String> = (0..60).map(|n| format!("f{n:02}.txt")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut app = crate::ui::harness::app(&refs);
    press(&mut app, key(Key::Down));
    let state = |app: &App| {
        let v = app.tab().view.as_ref().unwrap();
        (v.focus.and_then(|f| v.row_of(f)), v.selected().collect::<Vec<_>>())
    };
    let picked = state(&app).1;
    press(&mut app, ctrl(Key::End));
    assert_eq!(state(&app), (Some(59), picked.clone()));
    press(&mut app, ctrl(Key::PageUp));
    let up = state(&app);
    assert!(up.0.is_some_and(|r| r < 59) && up.1 == picked, "{up:?}");
    press(&mut app, ctrl(Key::Home));
    assert_eq!(state(&app), (Some(0), picked.clone()));
    press(&mut app, ctrl(Key::PageDown));
    let down = state(&app);
    assert!(down.0.is_some_and(|r| r > 0) && down.1 == picked, "{down:?}");
    assert_eq!(app.tabs.cur, 0, "Ctrl+PageDown stays in the tab on Windows");
    let unix = crate::ui::keymap::defaults_for(true);
    assert_eq!(unix.owner(ctrl(Key::PageDown)).map(|i| ACTIONS[i].id), Some("tab.next"));
    assert_eq!(unix.owner(ctrl(Key::PageUp)).map(|i| ACTIONS[i].id), Some("tab.previous"));
    assert_eq!(unix.owner(ctrl(Key::Home)).map(|i| ACTIONS[i].id), Some("list.cursor_first"));
}

#[test]
fn ctrl_e_and_ctrl_f_focus_the_filter_box_on_windows_only() {
    let windows = crate::ui::keymap::defaults_for(false);
    let unix = crate::ui::keymap::defaults_for(true);
    assert_eq!(windows.owner(ctrl(c('E'))).map(|i| ACTIONS[i].id), Some("view.filter"));
    assert_eq!(unix.owner(ctrl(c('E'))).map(|i| ACTIONS[i].id), Some("subfolders.toggle"));
    assert_eq!(unix.owner(ctrl(c('F'))).map(|i| ACTIONS[i].id), Some("view.filter"));
}

fn clipboard(app: &mut App) -> Vec<String> {
    app.drain_effects().filter_map(|e| if let Effect::SetClipboard(s) = e { Some(s) } else { None }).collect()
}

#[test]
fn copy_as_path_quotes_like_explorer_on_windows() {
    let mut app = crate::ui::harness::app(&["a.txt", "b c.txt"]);
    press(&mut app, ctrl(c('A')));
    app.drain_effects().for_each(drop);
    press(&mut app, ctrl_shift(c('C')));
    assert_eq!(clipboard(&mut app), [[r#""C:\Work\a.txt""#, r#""C:\Work\b c.txt""#].join("\r\n")]);
    assert!(app.run_action("item.copy_path_smart", Instant::now()));
    assert_eq!(clipboard(&mut app), [[r"C:\Work\a.txt", r#""C:\Work\b c.txt""#].join("\r\n")]);
    assert_eq!(app.as_path_label(), "Copy as path");
    app.set_caps(crate::caps::Caps { unix_paths: true });
    assert_eq!(app.as_path_quote(), Quote::Never);
    assert_eq!(app.as_path_text(&Location::parse(r"C:\Work\b c.txt").unwrap()), r"C:\Work\b c.txt");
    assert_eq!(app.as_path_label(), "Copy path");
}

#[test]
fn each_action_keeps_the_app_consistent_in_edge_states() {
    use crate::path::FsPath;
    use crate::provider::FileOp;
    use crate::ui::harness::{app, frame};
    use std::panic::{catch_unwind, AssertUnwindSafe};

    let mut panics = Vec::new();
    let mut executed = std::collections::HashSet::new();
    for unix in [false, true] {
        for scenario in ["no tabs", "empty", "no selection", "multi-selection", "search", "archive", "WSL", "confirmation", "network"] {
            for action in ACTIONS {
                let now = Instant::now();
                let location = match scenario {
                    "archive" => Location::parse(r"C:\Work\c.zip\folder"),
                    "WSL" => Location::parse(r"\\wsl.localhost\Ubuntu\home"),
                    "network" => Some(Location::Local(FsPath::network())),
                    _ => None,
                };
                let mut a = if let Some(path) = location { App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), now) } else { app(if matches!(scenario, "empty" | "no tabs") { &[] } else { &["a.txt", "b.png", "c.zip"] }) };
                a.builtin_archives = true;
                a.set_caps(crate::caps::Caps { unix_paths: unix });
                match scenario {
                    "no tabs" => a.tabs.items.clear(),
                    "multi-selection" => {
                        assert!(a.run_action("select.all", now));
                    }
                    "search" => a.open_search(),
                    "archive" => {
                        a.archives_as_folders = true;
                        assert!(a.archive_view().is_some());
                    }
                    "confirmation" => a.ask_confirm(FileOp::Delete(vec![FsPath::parse(r"C:\Work\a.txt").unwrap()])),
                    _ => {}
                }
                a.drain_effects().for_each(drop);
                let checked = catch_unwind(AssertUnwindSafe(|| {
                    let _ = a.available(action.id);
                    if a.run_action(action.id, now) {
                        executed.insert(action.id);
                    }
                    if scenario == "no tabs" {
                        assert!(a.tabs.items.is_empty());
                        assert!(a.drain_effects().next().is_none());
                        return;
                    }
                    assert!(a.tabs.cur < a.tabs.items.len());
                    assert_eq!(a.tabs.items.iter().map(|tab| tab.id).collect::<std::collections::HashSet<_>>().len(), a.tabs.items.len());
                    for tab in &a.tabs.items {
                        if let Some(view) = &tab.view {
                            let count = view.listing().len() as u32;
                            assert!(view.focus.is_none_or(|index| index < count));
                            assert!(view.selected().all(|index| index < count));
                        }
                    }
                    frame(&mut a);
                }));
                if checked.is_err() {
                    panics.push((unix, scenario, action.id));
                }
            }
        }
    }
    assert!(panics.is_empty(), "{panics:?}");
    let missing: Vec<_> = ACTIONS.iter().filter(|a| a.run.is_some() && !executed.contains(a.id)).map(|a| a.id).collect();
    assert!(missing.is_empty(), "actions not exercised: {missing:?}");
}
