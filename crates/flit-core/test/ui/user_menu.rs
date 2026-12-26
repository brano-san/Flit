use super::*;

#[test]
fn uri_actions_keep_the_system_opener_route() {
    let dir = FsPath::parse("/tmp").unwrap();
    for startup_notify in [false, true] {
        let entry = UserEntry { command: "https://example.com/docs".into(), startup_notify, ..UserEntry::default() };
        let Some(Launch::Command { runs, .. }) = entry_launch(&entry, &Places { items: &[], dir: "/tmp" }, &[], &dir) else {
            panic!("a URI must carry its notification preference to the opener");
        };
        assert_eq!(runs[0].0, ["https://example.com/docs"]);
        assert_eq!(runs[0].1, [("FLIT_STARTUP_NOTIFY".to_owned(), if startup_notify { "1" } else { "0" }.to_owned())]);
    }
}
use crate::input::{Event, MouseButton};
use crate::listing::{attr, DirSnapshot, Listing, Meta};
use crate::location::Location;
use crate::provider::ProviderRequest;
use crate::sort::{self, CaseMode, SortKeys, ViewSpec};
use crate::text::tests::Mono;
use crate::ui::form::Control;
use crate::ui::{Effect, Persisted, ShellMenu};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn app(items: &[(&str, bool)]) -> App {
    let items = items.iter().map(|(n, dir)| (n.as_bytes(), *dir)).collect::<Vec<_>>();
    app_at(Location::parse(r"C:\x").unwrap(), &items)
}

fn app_at(path: Location, items: &[(&[u8], bool)]) -> App {
    let mut app = App::new(Persisted { path, ..Default::default() }, Vec::new(), 0, false, 1.0, (1000, 600), Instant::now());
    let t = app.tab();
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for &(n, dir) in items {
        let i = listing.push(n, Meta { attrs: if dir { attr::DIR } else { 0 }, ..Default::default() });
        keys.push(listing.name(i));
    }
    let mut order = Vec::new();
    sort::sort(&listing, &keys, ViewSpec::default(), &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view: ViewSpec::default(), done: true, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    app.poll();
    app.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    app.drain_effects().for_each(drop);
    app
}

fn command(name: &str, icon: &str, command: &str) -> UserEntry {
    UserEntry { name: name.into(), icon: icon.into(), command: command.into(), ..UserEntry::default() }
}

fn entries() -> Vec<UserEntry> {
    let markdown = UserEntry { patterns: ".md, MARKDOWN".into(), categories: vec!["text".into()], ..command("Preview", "eye", "mdview {path}") };
    let here = UserEntry { categories: vec!["background".into()], ..command("Terminal here", "terminal", "wt -d {dir}") };
    let tools = UserEntry { name: "Tools".into(), submenu: Some(vec![command("Hash", "", "hasher \"{name}\" {paths}")]), ..UserEntry::default() };
    vec![command("Code", "C:\\icons\\code.png", "code --goto {paths}"), markdown, here, tools]
}

fn right_click(a: &mut App, row: Option<usize>) -> ShellMenu {
    let l = &a.layout;
    let (x, y) = (l.cols[0].x + 200.0, row.map_or(l.list.y + 200.0, |r| l.list.y + (r as f32 + 0.5) * l.row_h));
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Right, clicks: 1 }, Instant::now());
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Right }, Instant::now());
    a.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m) } else { None }).unwrap()
}

fn labels(items: &[MenuItem]) -> Vec<String> {
    items
        .iter()
        .flat_map(|i| match i {
            MenuItem::Command { label, .. } => vec![label.clone()],
            MenuItem::Submenu { label, items } => labels(items).into_iter().map(|l| format!("{label}/{l}")).collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn launched(a: &mut App, menu: &ShellMenu, label: &str) -> Launch {
    let k = labels(&menu.menu).iter().position(|l| l == label).unwrap_or_else(|| panic!("{label} missing"));
    a.on_event(&Event::MenuCommand(k), Instant::now());
    a.drain_effects()
        .find_map(|e| match e {
            Effect::Provider { req: ProviderRequest::Launch { launch, .. }, .. } => Some(launch),
            _ => None,
        })
        .unwrap()
}

fn shown(p: &str) -> String {
    FsPath::parse(p).unwrap().display().into_owned()
}

#[test]
fn entries_persist_as_plain_json_and_reject_what_they_cannot_run() {
    let list = entries();
    let j = to_json(&list);
    assert_eq!(j[0], json!({ "name": "Code", "icon": "C:\\icons\\code.png", "percent": true, "command": "code --goto {paths}", "show": ["files", "folders"] }));
    assert_eq!(j[3]["items"][0]["command"], "hasher \"{name}\" {paths}");
    assert_eq!(from_json(&j), Some(list));
    assert!(from_json(&json!([{ "name": "x", "command": "a" }])).unwrap()[0].wants(Some(&[(false, b"a"), (true, b"dir")])), "files and folders by default");
    assert_eq!(from_json(&json!([{ "name": "x" }])), None, "a command needs a command line");
    assert_eq!(from_json(&json!([{ "name": "", "command": "a" }])), None);
    assert_eq!(from_json(&json!([{ "name": "s", "items": [{ "name": "t", "items": [] }] }])), None, "submenus nest one level");
    let doc = crate::ui::settings::parse(&json!({ "menu.custom": j }).to_string());
    assert_eq!(doc.value("menu.custom"), Some(&crate::ui::Value::Menu(entries())));
}

#[test]
fn entries_match_files_folders_background_and_extensions() {
    let list = entries();
    let file: &[(bool, &[u8])] = &[(false, b"notes.MD")];
    let mixed: &[(bool, &[u8])] = &[(false, b"a.txt"), (true, b"sub")];
    assert!(list[0].wants(Some(file)) && list[0].wants(Some(mixed)) && !list[0].wants(None));
    assert!(list[1].wants(Some(file)) && !list[1].wants(Some(&[(false, b"a.txt")])) && !list[1].wants(Some(&[(true, b"x.md")])));
    assert!(list[2].wants(None) && !list[2].wants(Some(file)));
}

#[test]
fn action_metadata_filters_and_shortcuts_survive_persistence() {
    let e = UserEntry { description: "Open the selected text files".into(), shortcut: "Ctrl+Shift+H".into(), startup_notify: true, patterns: "report-*.txt; notes?.md".into(), selection: 2, categories: vec!["text".into()], ..command("Inspect", "text", "inspect %F") };
    assert_eq!(from_json(&to_json(std::slice::from_ref(&e))), Some(vec![e.clone()]));
    assert!(e.wants(Some(&[(false, b"report-1.txt"), (false, b"notes2.md")])));
    assert!(!e.wants(Some(&[(false, b"report-1.txt")])));
    assert!(!e.wants(Some(&[(false, b"report-1.txt"), (false, b"image.png")])));
    assert!(!e.wants(Some(&[(false, b"report-1.txt"), (true, b"report-2.txt")])));
    for shortcut in ["not a shortcut", "H", "Shift+Down"] {
        let loaded = from_json(&json!([{ "name": "Kept", "command": "x", "shortcut": shortcut }])).expect("an unusable shortcut never drops the entry");
        assert_eq!((&*loaded[0].name, &*loaded[0].shortcut), ("Kept", ""));
    }
}

#[test]
fn values_from_a_newer_flit_never_drop_the_menu() {
    let list = json!([
        { "name": "Other", "command": "y" },
        { "name": "Newer", "command": "x", "selection": 7, "categories": ["archive", "text", 3], "startup_notify": "yes" },
    ]);
    let loaded = from_json(&list).expect("one entry with unknown values keeps the whole menu");
    assert_eq!(loaded.len(), 2);
    let e = &loaded[1];
    assert_eq!((e.selection, e.startup_notify), (0, false));
    assert_eq!(e.categories, ["archive", "text"]);
    assert!(e.wants(Some(&[(false, b"notes.txt")])));
    assert!(!e.wants(Some(&[(false, b"song.mp3")])));
    assert_eq!(from_json(&to_json(&loaded)).unwrap()[1].categories, ["archive", "text"], "unknown categories are saved back");
}

#[test]
fn commands_saved_before_percent_placeholders_keep_their_percent_signs_literal() {
    let old = from_json(&json!([{ "name": "Day", "command": "cmd /c echo %DATE% %f {path}" }])).unwrap();
    assert_eq!(old[0].command, "cmd /c echo %%DATE%% %%f {path}");
    let (_, args) = crate::cmdline::expand(&old[0].command, false, &Places { items: &[r"C:\x\a.txt".into()], dir: r"C:\x" }).unwrap();
    assert_eq!(args, ["/c", "echo", "%DATE%", "%f", r"C:\x\a.txt"]);
    assert_eq!(from_json(&to_json(&old)), Some(old.clone()), "a migrated command is saved once and never escaped again");
    let fresh = from_json(&json!([{ "name": "Day", "percent": true, "command": "tool %f" }])).unwrap();
    assert_eq!(fresh[0].command, "tool %f");
}

#[test]
fn custom_shortcuts_need_a_modifier_and_a_free_chord() {
    let mut a = app(&[("notes.md", false)]);
    a.settings.opts.user_menu = vec![UserEntry { shortcut: "Ctrl+Alt+J".into(), ..command("Other", "", "other %f") }];
    a.new_user_entry(false);
    let keymap = crate::ui::keymap::defaults();
    let taken = (0..crate::ui::actions::ACTIONS.len()).filter(|&i| a.supports(crate::ui::actions::ACTIONS[i].id)).find_map(|i| keymap.keys(i).iter().find(|c| c.mods.ctrl).map(crate::ui::actions::chord_text));
    let mut tries = vec!["H", "Shift+Down", "Ctrl+Alt+J"];
    tries.extend(taken.as_deref());
    for shortcut in tries {
        form_texts(&mut a, &[(NAME, "Preview"), (COMMAND, "preview %F"), (SHORTCUT, shortcut)], &[]);
        a.form_submit(0);
        assert!(a.dialogs.form.as_ref().is_some_and(|f| f.error), "{shortcut} must be refused");
    }
    form_texts(&mut a, &[(SHORTCUT, "F7")], &[]);
    a.form_submit(0);
    assert!(a.dialogs.form.is_none());
    a.edit_user_entry(EntryAt { top: 1, child: None });
    a.form_submit(0);
    assert!(a.dialogs.form.is_none(), "an entry keeps its own shortcut when edited");
}

#[test]
fn the_editor_refuses_two_list_placeholders_in_one_argument() {
    let mut a = app(&[("notes.md", false)]);
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Pairs"), (COMMAND, "tool %F:%N")], &[]);
    a.form_submit(0);
    assert!(a.dialogs.form.as_ref().is_some_and(|f| f.error));
    form_texts(&mut a, &[(COMMAND, "tool %F %N")], &[]);
    a.form_submit(0);
    assert!(a.dialogs.form.is_none());
}

#[test]
fn built_in_bindings_win_over_custom_shortcuts() {
    let mut a = app(&[("a.txt", false)]);
    let keymap = crate::ui::keymap::defaults();
    let chord = (0..crate::ui::actions::ACTIONS.len()).filter(|&i| a.supports(crate::ui::actions::ACTIONS[i].id)).find_map(|i| keymap.keys(i).iter().find(|c| c.mods.ctrl && c.key == crate::input::Key::Char('C')).copied()).unwrap();
    a.settings.opts.user_menu = vec![UserEntry { shortcut: crate::ui::actions::chord_text(&chord), ..command("Shadow", "", "shadow %f") }];
    right_click(&mut a, Some(0));
    a.focus = crate::ui::Focus::List;
    a.drain_effects().for_each(drop);
    a.on_event(&Event::Key { key: chord.key, mods: chord.mods, pressed: true }, Instant::now());
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Launch { launch: Launch::Command { .. }, .. }, .. })));
}

#[test]
fn custom_shortcut_launches_only_when_appearance_conditions_match() {
    let mut a = app(&[("a b.txt", false)]);
    a.settings.opts.user_menu = vec![UserEntry { shortcut: "Ctrl+Shift+H".into(), startup_notify: true, ..command("Inspect", "text", "inspect %F") }];
    right_click(&mut a, Some(0));
    let mods = crate::input::Mods { ctrl: true, shift: true, alt: false };
    assert!(a.user_shortcut(crate::input::Key::Char('H'), mods));
    let launch = a
        .drain_effects()
        .find_map(|e| match e {
            Effect::Provider { req: ProviderRequest::Launch { launch, .. }, .. } => Some(launch),
            _ => None,
        })
        .unwrap();
    let Launch::Command { runs, .. } = launch else { panic!("custom actions use argv") };
    assert_eq!(runs[0].0, ["inspect".to_owned(), shown(r"C:\x\a b.txt")]);
    assert_eq!(runs[0].1, [("FLIT_STARTUP_NOTIFY".into(), "1".into())]);
    a.settings.opts.user_menu[0].patterns = "*.png".into();
    assert!(!a.user_shortcut(crate::input::Key::Char('H'), mods));
}

#[test]
fn editor_saves_metadata_and_rejects_invalid_shortcuts() {
    let mut a = app(&[("notes.md", false)]);
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Preview"), (COMMAND, "preview %F"), (DESCRIPTION, "Preview Markdown"), (SHORTCUT, "invalid shortcut"), (PATTERNS, "*.md")], &[(SELECTION, 1)]);
    a.form_submit(0);
    assert!(a.dialogs.form.as_ref().is_some_and(|f| f.error));
    form_texts(&mut a, &[(SHORTCUT, "Ctrl+Shift+H")], &[]);
    if let Some(Control::Check { on, .. }) = a.dialogs.form.as_mut().unwrap().controls.get_mut(NOTIFY) {
        *on = true;
    }
    a.form_submit(0);
    assert!(a.dialogs.form.is_none());
    let e = &a.settings.opts.user_menu[0];
    assert_eq!((&*e.description, &*e.shortcut, &*e.patterns, e.selection, e.startup_notify), ("Preview Markdown", "Ctrl+Shift+H", "*.md", 1, true));
    assert_eq!(from_json(&to_json(&a.settings.opts.user_menu)), Some(a.settings.opts.user_menu.clone()));
    a.edit_user_entry(EntryAt { top: 0, child: None });
    assert_eq!(a.dialogs.form.as_ref().unwrap().text(DESCRIPTION), "Preview Markdown");
}

#[test]
fn keyboard_events_invoke_custom_actions_only_from_the_file_list() {
    let mut a = app(&[("a.txt", false)]);
    a.settings.opts.user_menu = vec![UserEntry { shortcut: "Ctrl+Shift+H".into(), ..command("Inspect", "", "inspect %f") }];
    right_click(&mut a, Some(0));
    a.focus = crate::ui::Focus::List;
    let event = Event::Key { key: crate::input::Key::Char('H'), mods: crate::input::Mods { ctrl: true, shift: true, alt: false }, pressed: true };
    a.on_event(&event, Instant::now());
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Launch { launch: Launch::Command { .. }, .. }, .. })));
    a.new_user_entry(false);
    a.on_event(&event, Instant::now());
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Launch { .. }, .. })));
}

#[test]
fn chosen_entries_launch_their_command_with_each_path_quoted_for_the_platform() {
    let mut a = app(&[("a b.txt", false), ("notes.md", false), ("sub", true)]);
    a.settings.opts.user_menu = entries();
    let rows: Vec<String> = a.tab().view.as_ref().unwrap().rows().iter().map(|&i| String::from_utf8_lossy(a.tab().view.as_ref().unwrap().listing().name(i)).into_owned()).collect();
    let row = |n: &str| rows.iter().position(|r| r == n);
    let menu = right_click(&mut a, row("a b.txt"));
    let shown_labels = labels(&menu.menu);
    assert!(shown_labels.contains(&"Code".into()) && shown_labels.contains(&"Tools/Hash".into()), "{shown_labels:?}");
    assert!(!shown_labels.iter().any(|l| l == "Preview" || l == "Terminal here"), "{shown_labels:?}");
    let file = shown(r"C:\x\a b.txt");
    let want = Launch::Command { runs: vec![(vec!["code".into(), "--goto".into(), file.clone()], vec![("FLIT_STARTUP_NOTIFY".into(), "0".into())])], dir: FsPath::parse(r"C:\x") };
    assert_eq!(launched(&mut a, &menu, "Code"), want);
    let menu = right_click(&mut a, row("a b.txt"));
    let Launch::Command { runs, .. } = launched(&mut a, &menu, "Tools/Hash") else { panic!() };
    assert_eq!(runs[0].0, ["hasher".to_owned(), "a b.txt".into(), file]);
    assert!(labels(&right_click(&mut a, row("notes.md")).menu).contains(&"Preview".into()));
    let background = right_click(&mut a, None);
    let Launch::Command { runs, .. } = launched(&mut a, &background, "Terminal here") else { panic!() };
    assert_eq!(runs[0].0, ["wt".to_owned(), "-d".into(), shown(r"C:\x")]);
}

#[test]
fn image_icons_are_requested_once_from_the_file_through_the_icon_pipeline() {
    let mut a = app(&[("a.txt", false)]);
    let exe = UserEntry { icon: "C:\\tools\\app.exe".into(), ..command("App", "", "app") };
    a.settings.opts.user_menu = vec![command("Code", "C:\\icons\\code.png", "code {path}"), exe];
    let menu = right_click(&mut a, Some(0));
    a.on_event(&Event::ShowMenu { items: menu.menu, x: 100.0, y: 100.0, launches: Vec::new(), kind: crate::ui::MenuKind::File, shell: Vec::new(), pending: false }, Instant::now());
    let mut g = Gfx::new(Mono, 256);
    a.frame(&mut g, Instant::now());
    a.frame(&mut g, Instant::now());
    let asked: Vec<(IconKind, String)> = a.drain_effects().filter_map(|e| if let Effect::Icon(r) = e { Some((r.kind, r.path.display().into_owned())) } else { None }).collect();
    assert_eq!(asked, [(IconKind::Thumbnail, shown("C:\\icons\\code.png")), (IconKind::File, shown("C:\\tools\\app.exe"))]);
}

fn form_texts(a: &mut App, texts: &[(usize, &str)], choices: &[(usize, usize)]) {
    let f = a.dialogs.form.as_mut().expect("the editor is open");
    for &(k, t) in texts {
        f.set_text(k, t);
    }
    for &(k, v) in choices {
        if let Some(Control::Choice { sel, .. }) = f.controls.get_mut(k) {
            *sel = v;
        }
    }
}

#[test]
fn custom_command_choice_opens_a_list_and_commits_only_the_picked_option() {
    use crate::input::{Key, Mods};
    let mut a = app(&[]);
    a.new_user_entry(false);
    let mut g = Gfx::new(Mono, 1024);
    a.form_a11y_focus(SELECTION);
    a.frame(&mut g, Instant::now());
    let r = action_node(&mut a, crate::a11y::Role::ComboBox, S::UserMenuSelection.t()).bounds;
    let (x, y) = (r.right() - 16.0, r.y + r.h / 2.0);
    let now = Instant::now();
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, now);
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, now);
    assert_eq!(a.dialogs.form.as_ref().unwrap().choice(SELECTION), 0, "opening the list does not change the value");
    a.frame(&mut g, now);
    assert!(a.own_menu_open());
    for key in [Key::Down, Key::Enter] {
        a.on_event(&Event::Key { key, mods: Mods::default(), pressed: true }, now);
    }
    assert!(!a.own_menu_open());
    assert_eq!(a.dialogs.form.as_ref().unwrap().choice(SELECTION), 1);
}

#[test]
fn the_options_editor_adds_moves_edits_and_deletes_entries() {
    let mut a = app(&[("a.txt", false)]);
    a.open_settings(Some(crate::ui::Page::Menu));
    a.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    assert!(a.settings_lines().contains(&S::MenuEditorOwn.t().to_owned()));
    a.new_user_entry(true);
    form_texts(&mut a, &[(NAME, "Dev")], &[]);
    a.form_submit(0);
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Code"), (COMMAND, "  ")], &[]);
    a.dialogs.form.as_mut().unwrap().controls[ICON] = icon_control("terminal");
    a.form_submit(0);
    assert!(a.dialogs.form.as_ref().is_some_and(|f| f.error), "an empty command keeps the editor open");
    form_texts(&mut a, &[(COMMAND, "code {paths}")], &[]);
    a.form_submit(0);
    assert_eq!(a.settings.opts.user_menu[1], UserEntry { icon: GLYPHS[0].0.into(), ..command("Code", "", "code {paths}") });
    a.edit_user_entry(EntryAt { top: 1, child: None });
    form_texts(&mut a, &[], &[(PLACE, 1)]);
    a.dialogs.form.as_mut().unwrap().controls[ICON] = icon_control(r"D:\i.png");
    a.form_submit(0);
    let (request, _) = requested_icon_check(&mut a);
    a.on_action_icon_checked(request, true);
    assert_eq!(a.settings.opts.user_menu.len(), 1);
    assert_eq!(a.settings.opts.user_menu[0].submenu.as_ref().map(|s| (s[0].name.as_str(), s[0].icon.as_str())), Some(("Code", "D:\\i.png")), "moved into the submenu with an image icon");
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Second"), (COMMAND, "x")], &[]);
    a.form_submit(0);
    a.raise_user_entry(EntryAt { top: 1, child: None });
    assert_eq!(a.settings.opts.user_menu.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Second", "Dev"]);
    a.frame(&mut Gfx::new(Mono, 1024), Instant::now());
    assert!(a.settings_lines().iter().any(|l| l == "entry   Code"), "{:?}", a.settings_lines());
    a.delete_user_entry(EntryAt { top: 1, child: Some(0) });
    a.delete_user_entry(EntryAt { top: 0, child: None });
    assert_eq!(a.settings.opts.user_menu.iter().map(|e| (e.name.as_str(), e.submenu.as_ref().map(Vec::len))).collect::<Vec<_>>(), [("Dev", Some(0))]);
}

#[test]
fn a_command_that_the_settings_file_cannot_hold_is_refused_and_nothing_is_lost() {
    let mut a = app(&[]);
    a.settings.opts.user_menu = entries();
    let before = a.settings.opts.user_menu.clone();
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Long"), (COMMAND, &"x".repeat(5000))], &[]);
    a.form_submit(0);
    assert!(a.dialogs.form.as_ref().is_some_and(|f| f.error), "the editor stays open with the text");
    assert_eq!(a.settings.opts.user_menu, before);
    form_texts(&mut a, &[(COMMAND, &"x".repeat(MAX_TEXT))], &[]);
    a.form_submit(0);
    assert!(a.dialogs.form.is_none());
    let text = crate::ui::settings::render(&a.setting_values(), &serde_json::Map::new(), None);
    let mut b = app(&[]);
    b.apply_doc(&crate::ui::settings::parse(&text));
    assert_eq!(b.settings.opts.user_menu.len(), before.len() + 1);
    assert_eq!(b.settings.opts.user_menu, a.settings.opts.user_menu);
}

#[test]
fn action_urls_keep_the_original_bytes_of_unix_names() {
    let path = FsPath::parse_exact(b"/tmp/\xff").unwrap();
    let mut a = app_at(Location::Local(path), &[(b"a\x80#%.txt", false)]);
    let mut e = command("Send", "", "send %u %U");
    e.categories.push("background".into());
    a.settings.opts.user_menu = vec![e];
    for (row, url) in [(Some(0), "file:///tmp/%FF/a%80%23%25.txt"), (None, "file:///tmp/%FF")] {
        let menu = right_click(&mut a, row);
        let Launch::Command { runs, .. } = launched(&mut a, &menu, "Send") else { panic!() };
        assert_eq!(runs[0].0, ["send", url, url]);
    }
}

fn click_point(a: &mut App, x: f32, y: f32, now: Instant) {
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, now);
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, now);
}

#[test]
fn command_help_survives_pointer_motion_and_escape_preserves_the_draft() {
    use crate::input::{Key, Mods};
    let now = Instant::now();
    let mut a = app(&[]);
    a.new_user_entry(false);
    form_texts(&mut a, &[(COMMAND, "tool %U")], &[]);
    a.frame(&mut Gfx::new(Mono, 1024), now);
    let row = a.dialogs.form.as_ref().unwrap().rows[COMMAND];
    let tree = a.accessibility();
    let info = tree.nodes.iter().find(|n| n.role == crate::a11y::Role::Button && row.contains(n.bounds.x + n.bounds.w / 2.0, n.bounds.y + n.bounds.h / 2.0)).expect("command help button");
    let (x, y) = (info.bounds.x + info.bounds.w / 2.0, info.bounds.y + info.bounds.h / 2.0);
    let esc = Event::Key { key: Key::Escape, mods: Mods::default(), pressed: true };
    a.set_tooltips(false);
    click_point(&mut a, x, y, now);
    let tip = a.tooltip().expect("click shows help immediately");
    assert_eq!(tip.line, info.name);
    for code in ["{path}", "{paths}", "{name}", "{dir}", "%f", "%F", "%n", "%N", "%d", "%D", "%u", "%U", "%%"] {
        assert!(tip.details.iter().any(|line| line.contains(code) && line.len() > code.len()), "{code}");
    }
    a.on_event(&Event::MouseMove { x: 2.0, y: 2.0 }, now);
    assert_eq!(a.tooltip(), Some(tip));
    a.on_event(&esc, now);
    assert!(a.tooltip().is_none());
    assert_eq!(a.dialogs.form.as_ref().unwrap().text(COMMAND), "tool %U");
    click_point(&mut a, x, y, now);
    click_point(&mut a, x, y, now);
    assert!(a.tooltip().is_none());
    click_point(&mut a, x, y, now);
    click_point(&mut a, row.x, y, now);
    assert!(a.tooltip().is_none());
    a.set_tooltips(true);
    a.hover = super::super::Hit::Menu;
    a.tip_hover(a.hover, now);
    a.tip_timer(now + Duration::from_secs(1));
    assert!(a.tooltip().is_some(), "ordinary hover tooltip is visible");
    a.on_event(&esc, now);
    assert!(a.dialogs.form.is_none());
}

#[test]
fn legacy_extensions_and_patterns_keep_their_intersection_after_editing_and_reloading() {
    let source = json!([
        {"name":"Text","command":"send","show":["files","background"],"extensions":"txt md"},
        {"name":"Reports","command":"send","show":["files","folders"],"extensions":"txt","patterns":"report *;x?.md"}
    ]);
    let mut a = app(&[]);
    a.settings.opts.user_menu = from_json(&source).unwrap();
    for i in 0..2 {
        a.edit_user_entry(EntryAt { top: i, child: None });
        let f = a.dialogs.form.as_ref().unwrap();
        assert_eq!(f.flags(CATEGORIES).len(), 7);
        a.form_submit(0);
        assert!(a.dialogs.form.is_none());
    }
    let doc = crate::ui::settings::parse(&json!({"menu.custom":to_json(&a.settings.opts.user_menu)}).to_string());
    let Some(crate::ui::Value::Menu(entries)) = doc.value("menu.custom") else { panic!() };
    for (entry, background, cases) in [
        (&entries[0], true, vec![(false, "a.txt", true), (false, "a.png", false), (true, "folder", false)]),
        (&entries[1], false, vec![(false, "report a.txt", true), (false, "report a.png", false), (false, "notes.txt", false), (true, "report folder", true), (false, "x1.md", false)]),
    ] {
        assert_eq!(entry.wants(None), background);
        for (dir, name, expected) in cases {
            assert_eq!(entry.wants(Some(&[(dir, name.as_bytes())])), expected, "{name}");
        }
    }
}

#[test]
fn saving_and_reloading_preserves_action_fields_and_visibility() {
    let long_patterns = format!("{}a.txt", "x* ".repeat((MAX_TEXT - 5) / 3));
    let cases: &[(&str, &[&str], &str, &str, usize)] = &[
        ("folders", &["folder"], "", "", 0),
        ("audio", &["audio"], "", "", 0),
        ("video", &["video"], "", "", 0),
        ("images", &["image"], "", "", 0),
        ("text", &["text"], "", "", 0),
        ("other files", &["other"], "", "", 0),
        ("background", &["background"], "", "", 0),
        ("all categories", &CATEGORY_IDS, "", "", 0),
        ("folders and background", &["folder", "background"], "", "", 0),
        ("extensions", &["text"], "txt, md", "", 0),
        ("extensions and folders", &["folder", "text"], "txt, */", "", 0),
        ("wildcards", &CATEGORY_IDS, "a*?.txt, ?.md", "", 1),
        ("literal comma", &["text"], r#""My, File.txt""#, "", 0),
        ("literal quote", &["text"], r#""a""b.txt""#, "", 0),
        ("folder pattern", &["folder", "text"], "build/", "", 0),
        ("legacy extension intersection", &CATEGORY_IDS, "a*, b*", "txt md", 2),
        ("reordered categories", &["background", "text", "folder"], "build/, txt", "", 0),
        ("long patterns", &CATEGORY_IDS, &long_patterns, "", 0),
    ];
    let items: &[(bool, &[u8])] = &[(true, b"build"), (true, b"src"), (false, b"a.txt"), (false, b"A.TXT"), (false, b"b.md"), (false, b"c.png"), (false, b"song.mp3"), (false, b"My, File.txt"), (false, b"a\"b.txt"), (false, b"clip.mp4"), (false, b"x.bin")];
    for &(name, categories, patterns, required_ext, selection) in cases {
        let entry = UserEntry {
            name: name.into(),
            icon: "terminal".into(),
            command: "open %U".into(),
            description: "Open selected items".into(),
            shortcut: "Ctrl+Shift+H".into(),
            startup_notify: true,
            categories: categories.iter().map(|&id| id.to_owned()).collect(),
            patterns: patterns.into(),
            required_ext: required_ext.into(),
            selection,
            submenu: None,
        };
        let restored = UserEntry::from_json(&entry.to_json(), false).unwrap();
        assert_eq!(restored, entry, "{name}");
        assert_eq!(restored.wants(None), entry.wants(None), "{name}: background");
        for item in items {
            let single = Some(std::slice::from_ref(item));
            assert_eq!(restored.wants(single), entry.wants(single), "{name}: {item:?}");
            for other in items {
                let pair = [*item, *other];
                assert_eq!(restored.wants(Some(&pair)), entry.wants(Some(&pair)), "{name}: {pair:?}");
            }
        }
    }
}

#[test]
fn unified_patterns_match_extensions_literal_names_and_folder_globs() {
    let mut a = app(&[]);
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Send"), (COMMAND, "send"), (PATTERNS, r#".TXT, "My File.pdf";build/ report-?.png "star*.jpg""#)], &[]);
    a.form_submit(0);
    let list = from_json(&to_json(&a.settings.opts.user_menu)).unwrap();
    for (dir, name, expected) in
        [(false, "a.txt", true), (false, "My File.pdf", true), (false, "file.pdf", false), (true, "build", true), (false, "build", false), (false, "report-a.png", true), (false, "report-ab.png", false), (false, "star*.jpg", true), (false, "star123.jpg", false)]
    {
        assert_eq!(list[0].wants(Some(&[(dir, name.as_bytes())])), expected, "{name}");
    }
}

#[test]
fn empty_action_and_submenu_categories_keep_the_editor_open() {
    let mut a = app(&[]);
    for submenu in [true, false] {
        a.new_user_entry(submenu);
        let f = a.dialogs.form.as_mut().unwrap();
        f.set_text(NAME, "Tools");
        if !submenu {
            f.set_text(COMMAND, "run");
        }
        for control in &mut f.controls {
            if let Control::Flags { items, .. } = control {
                for (_, on) in items {
                    *on = false;
                }
            }
        }
        a.form_submit(0);
        let f = a.dialogs.form.as_ref().expect("empty categories must be editable");
        assert!(f.error);
        assert_eq!(f.note, S::UserMenuNoCategories.t());
        a.form_submit(1);
    }
}

fn redraw(a: &mut App) {
    a.frame(&mut Gfx::new(Mono, 1024), Instant::now());
}

fn action_key(a: &mut App, key: crate::input::Key) {
    a.on_event(&Event::Key { key, mods: Default::default(), pressed: true }, Instant::now());
}

fn action_node(a: &mut App, role: crate::a11y::Role, name: &str) -> crate::a11y::Node {
    a.accessibility().nodes.into_iter().find(|n| n.role == role && n.name == name).unwrap_or_else(|| panic!("missing {role:?} {name}"))
}

fn click_action_icon(a: &mut App) {
    redraw(a);
    let r = action_node(a, crate::a11y::Role::Button, S::UserMenuIcon.t()).bounds;
    click_point(a, r.x + r.w / 2.0, r.y + r.h / 2.0, Instant::now());
    redraw(a);
}

#[test]
fn action_icon_search_and_keyboard_save_a_glyph() {
    use crate::a11y::Role;
    use crate::input::Key;
    let mut a = app(&[]);
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Run"), (COMMAND, "run")], &[]);
    click_action_icon(&mut a);
    let first = action_node(&mut a, Role::ListItem, S::UserMenuNoIcon.t());
    assert!(first.selected);
    action_key(&mut a, Key::End);
    redraw(&mut a);
    let last = action_node(&mut a, Role::ListItem, S::UserMenuGlyphArrow.t());
    assert!(last.selected && last.bounds.h > 0.0);
    action_key(&mut a, Key::PageUp);
    assert!(!action_node(&mut a, Role::ListItem, S::UserMenuGlyphArrow.t()).selected);
    action_key(&mut a, Key::PageDown);
    assert!(action_node(&mut a, Role::ListItem, S::UserMenuGlyphArrow.t()).selected);
    action_key(&mut a, Key::Home);
    action_key(&mut a, Key::Down);
    let below = a.accessibility().nodes.into_iter().find(|n| n.role == Role::ListItem && n.selected).unwrap();
    assert!(below.bounds.y > first.bounds.y);
    action_key(&mut a, Key::Up);
    assert!(action_node(&mut a, Role::ListItem, S::UserMenuNoIcon.t()).selected);
    let from = crate::i18n::lang();
    crate::i18n::set_lang(crate::i18n::Lang::Ru);
    a.relabel_form(from);
    a.form_insert_at(0, "ТеРм");
    let found = action_node(&mut a, Role::ListItem, S::UserMenuGlyphTerminal.t());
    assert!(found.selected);
    a.dialogs.form.as_mut().unwrap().set_text(0, "");
    a.form_insert_at(0, "no-such-glyph");
    assert_eq!(a.dialogs.form.as_ref().unwrap().note, S::UserMenuNoMatch.t());
    action_key(&mut a, Key::Enter);
    assert!(matches!(a.dialogs.form.as_ref().unwrap().kind, Kind::IconPicker(_)));
    a.dialogs.form.as_mut().unwrap().set_text(0, "");
    a.form_insert_at(0, "TeRm");
    redraw(&mut a);
    let grid: Vec<_> = a.accessibility().nodes.into_iter().filter(|n| n.role == Role::ListItem).collect();
    assert_eq!(grid.len(), 1);
    let terminal = grid[0].name.clone();
    a.dialogs.form.as_mut().unwrap().focus = 1;
    action_key(&mut a, Key::Right);
    action_key(&mut a, Key::Enter);
    redraw(&mut a);
    assert_eq!(action_node(&mut a, Role::Button, S::UserMenuIcon.t()).value, terminal);
    a.form_submit(0);
    assert_eq!(to_json(&a.settings.opts.user_menu)[0]["icon"], "terminal");
    crate::i18n::set_lang(from);
}

#[test]
fn action_icon_picker_keeps_the_old_image_on_cancel_and_clears_it_on_confirm() {
    use crate::a11y::Role;
    use crate::input::Key;
    let mut a = app(&[]);
    a.settings.opts.user_menu = from_json(&json!([{"name":"Edit","command":"run","icon":r"C:\icons\old.png"}])).unwrap();
    a.edit_user_entry(EntryAt { top: 0, child: None });
    a.on_event(&Event::Resized { width: 520, height: 320 }, Instant::now());
    a.dialogs.form.as_mut().unwrap().focus = ICON;
    action_key(&mut a, Key::Space);
    a.on_event(&Event::Char(' '), Instant::now());
    redraw(&mut a);
    assert_eq!(a.dialogs.form.as_ref().unwrap().text(0), "");
    let old = action_node(&mut a, Role::ListItem, "old.png");
    assert!(old.selected);
    let no_icon = action_node(&mut a, Role::ListItem, S::UserMenuNoIcon.t());
    let ok = action_node(&mut a, Role::Button, S::ArchiveOk.t());
    let cancel = action_node(&mut a, Role::Button, S::SettingsPageDialogCancel.t());
    for r in [old.bounds, no_icon.bounds, ok.bounds, cancel.bounds] {
        assert!(r.x >= 0.0 && r.y >= 0.0 && r.right() <= 520.0 && r.bottom() <= 320.0 && r.w > 0.0 && r.h > 0.0);
    }
    action_key(&mut a, Key::Home);
    action_key(&mut a, Key::Escape);
    redraw(&mut a);
    assert_eq!(action_node(&mut a, Role::Button, S::UserMenuIcon.t()).value, "old.png");
    action_key(&mut a, Key::Enter);
    redraw(&mut a);
    let r = action_node(&mut a, Role::ListItem, S::UserMenuNoIcon.t()).bounds;
    a.on_event(&Event::MouseDown { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0, button: MouseButton::Left, clicks: 2 }, Instant::now());
    a.on_event(&Event::MouseUp { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0, button: MouseButton::Left }, Instant::now());
    redraw(&mut a);
    assert_eq!(action_node(&mut a, Role::Button, S::UserMenuIcon.t()).value, S::UserMenuNoIcon.t());
    a.form_submit(0);
    assert!(a.settings.opts.user_menu[0].icon.is_empty());
}

#[test]
fn action_icon_browse_updates_the_selected_image() {
    use crate::input::Key;
    let mut a = app(&[]);
    a.new_user_entry(false);
    form_texts(&mut a, &[(NAME, "Image"), (COMMAND, "image")], &[]);
    click_action_icon(&mut a);
    let grid = a.dialogs.form.as_ref().unwrap().tiles(1).unwrap();
    let browse = grid.tiles.iter().find(|t| t.name == S::UserMenuChooseOwn.t()).unwrap();
    assert!(!browse.glyph.is_empty() && GLYPHS.iter().all(|(_, glyph, _)| *glyph != browse.glyph));
    action_key(&mut a, Key::Home);
    action_key(&mut a, Key::Right);
    action_key(&mut a, Key::Enter);
    let (request, exts) = a
        .drain_effects()
        .find_map(|e| match e {
            Effect::Settings(crate::ui::SettingsCmd::BrowseActionIcon { request, exts, .. }) => Some((request, exts)),
            _ => None,
        })
        .expect("system file picker");
    assert!(crate::preview::IMAGES.iter().chain(ICON_FILES.iter()).all(|ext| exts.contains(ext)));
    let image = FsPath::parse(r"C:\icons\sample.png").unwrap();
    a.on_action_icon_browsed(request.wrapping_add(1), Some(image.clone()));
    assert!(a.accessibility().by_name("sample.png").is_none());
    a.on_action_icon_browsed(request, Some(image.clone()));
    redraw(&mut a);
    assert!(action_node(&mut a, crate::a11y::Role::ListItem, "sample.png").selected);
    let ok = action_node(&mut a, crate::a11y::Role::Button, S::ArchiveOk.t()).bounds;
    click_point(&mut a, ok.x + ok.w / 2.0, ok.y + ok.h / 2.0, Instant::now());
    let (request, path) = requested_icon_check(&mut a);
    assert_eq!(path, image);
    a.on_action_icon_checked(request, true);
    redraw(&mut a);
    assert_eq!(action_node(&mut a, crate::a11y::Role::Button, S::UserMenuIcon.t()).value, "sample.png");
    a.form_submit(0);
    let (request, path) = requested_icon_check(&mut a);
    assert_eq!(path, image);
    a.on_action_icon_checked(request, false);
    assert!(a.settings.opts.user_menu.is_empty());
    assert_eq!(a.dialogs.form.as_ref().unwrap().note, S::UserMenuBadImage.t());
    a.form_submit(0);
    let (request, _) = requested_icon_check(&mut a);
    a.on_action_icon_checked(request, true);
    assert_eq!(a.settings.opts.user_menu[0].icon, image.display());
}
fn requested_icon_check(a: &mut App) -> (u64, FsPath) {
    a.drain_effects()
        .find_map(|e| match e {
            Effect::Settings(crate::ui::SettingsCmd::CheckActionIcon { request, path }) => Some((request, path)),
            _ => None,
        })
        .expect("asynchronous image validation")
}

#[test]
fn menu_categories_agree_with_what_the_inspector_shows() {
    for (ext, expected) in [("jpg", "image"), ("dng", "image"), ("svg", "image"), ("cr3", "image"), ("oga", "audio"), ("m2ts", "video"), ("ts", "text"), ("zip", "other"), ("exe", "other"), ("pdf", "other")] {
        assert_eq!(category(false, format!("a.{ext}").as_bytes()), expected, "{ext}");
    }
    for ext in ["txt", "md", "rs", "toml", "json", "yaml", "ini", "log", "cpp", "java", "go", "sh", "ps1", "srt", "rtf"] {
        assert_eq!(category(false, format!("a.{ext}").as_bytes()), "text", "{ext}");
    }
    let (text, other) = (["text"], ["other"]);
    for name in ["Makefile", "Dockerfile", "Jenkinsfile", "PKGBUILD", ".gitmodules", ".npmrc"] {
        let offered = |to: [&str; 1]| UserEntry { categories: to.map(str::to_owned).to_vec(), ..command("Edit", "", "edit {path}") }.wants(Some(&[(false, name.as_bytes())]));
        assert!(offered(text) && !offered(other), "the Inspector shows {name} as code");
        assert_eq!(category(true, name.as_bytes()), "folder");
    }
    assert_eq!(category(false, b"data"), "other");
}
