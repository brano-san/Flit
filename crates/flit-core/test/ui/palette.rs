use super::*;
use crate::input::Event;
use crate::text::tests::Mono;
use std::time::Duration;

fn draw(a: &mut App, now: Instant) {
    a.frame(&mut Gfx::new(Mono, 1024), now);
}

fn long_pick(now: Instant) -> App {
    let mut a = crate::ui::harness::app(&[]);
    let rows = (0..200).map(|i| (format!("row {i}"), String::new())).collect();
    a.open_pick(Palette::new(Pick::NewItem, rows, ""));
    draw(&mut a, now);
    a
}

fn pos(a: &App) -> f32 {
    a.nav.palette.as_ref().unwrap().scroll.pos
}

fn wheel_frame(a: &mut App, dy: f32, now: Instant) -> f32 {
    a.on_event(&Event::Wheel { dx: 0.0, dy }, now);
    assert!(a.dirty, "a wheel over the palette must request a frame");
    draw(a, now + Duration::from_millis(16));
    pos(a)
}

fn invoke_palette_command(a: &mut App, id: &str, now: Instant) {
    a.open_palette();
    let p = a.nav.palette.as_ref().unwrap();
    let i = (0..p.matches.len()).find(|&i| p.row_action(i).is_some_and(|k| ACTIONS[k].id == id)).unwrap();
    a.run_palette_item(i, now);
}

#[test]
fn w3_empty_palette_suggests_recent_and_frequent_commands() {
    let now = Instant::now();
    let mut a = crate::ui::harness::app(&[]);
    for id in ["view.hidden", "view.hidden", "view.hidden", "view.sort.name", "view.sort.size", "view.sort.type"] {
        invoke_palette_command(&mut a, id, now);
    }
    a.open_palette();
    let p = a.nav.palette.as_ref().unwrap();
    let ids: Vec<_> = (1..5).filter_map(|i| p.row_action(i).map(|k| ACTIONS[k].id)).collect();
    assert_eq!(ids, ["view.sort.type", "view.sort.size", "view.sort.name", "view.hidden"]);
}

#[test]
fn w3_palette_usage_does_not_override_typed_ranking() {
    let now = Instant::now();
    let mut a = crate::ui::harness::app(&[]);
    invoke_palette_command(&mut a, "view.hidden", now);
    a.open_palette();
    a.palette_insert("sort size");
    let p = a.nav.palette.as_ref().unwrap();
    assert_eq!(p.row_action(0).map(|k| ACTIONS[k].id), Some("view.sort.size"));
}

#[test]
fn w3_review_palette_history_ignores_shortcuts_and_programmatic_actions() {
    let now = Instant::now();
    let mut a = crate::ui::harness::app(&[]);
    a.set_caps(crate::caps::Caps { unix_paths: false });
    invoke_palette_command(&mut a, "view.hidden", now);
    let after_palette = a.command_usage();
    assert_ne!(after_palette, Default::default());
    press(&mut a, Key::Char('H'), CTRL);
    a.run_action("view.sort.size", now);
    assert_eq!(a.command_usage(), after_palette);
}

#[test]
fn w3_review_windows_palette_does_not_use_hidden_tab_selection_in_search() {
    let mut a = crate::ui::harness::app(&["hidden.txt"]);
    a.set_caps(crate::caps::Caps { unix_paths: false });
    a.tab_mut().view.as_mut().unwrap().set_selected(0, true);
    a.search_for("visible");
    a.open_palette();
    a.palette_insert("shell");
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::PaletteShell { .. })));
    a.close_palette();

    let gen = 1;
    a.on_search_event(crate::ui::SearchEvent::Done { gen, total: 1, version: 0 }, Instant::now());
    a.on_search_event(crate::ui::SearchEvent::Rows { gen, from: 0, rows: vec![crate::ui::SearchRow { name: b"visible.txt".to_vec(), dir: br"D:\results".to_vec(), meta: Default::default() }] }, Instant::now());
    press(&mut a, Key::Down, NONE);
    a.open_palette();
    a.palette_insert("shell");
    assert!(a.drain_effects().any(|e| matches!(e, Effect::PaletteShell { menu, .. }
        if menu.items.len() == 1 && menu.items[0].as_bytes() == br"D:\results\visible.txt")));
}

#[test]
fn w3_windows_palette_builds_the_shell_menu_only_for_the_shell_query() {
    let mut a = crate::ui::harness::app(&["selected.txt"]);
    a.set_caps(crate::caps::Caps { unix_paths: false });
    a.tab_mut().view.as_mut().unwrap().set_selected(0, true);
    a.open_palette();
    a.palette_insert("shel");
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::PaletteShell { .. })));
    a.palette_insert("l");
    let ticket = a
        .drain_effects()
        .find_map(|e| match e {
            Effect::PaletteShell { ticket, menu } => {
                assert_eq!(menu.items.len(), 1);
                Some(ticket)
            }
            _ => None,
        })
        .unwrap();
    let items = vec![super::super::MenuItem::command("Properties", "")];
    a.on_event(&Event::PaletteShell { ticket: ticket + 1, items: items.clone(), shell: vec![42] }, Instant::now());
    assert!(a.nav.palette.as_ref().unwrap().matches.is_empty());
    a.on_event(&Event::PaletteShell { ticket, items, shell: vec![42] }, Instant::now());
    a.run_palette_item(0, Instant::now());
    assert!(a.drain_effects().any(|e| matches!(e, Effect::PaletteShellPick { ticket: found, command: Some(42) } if found == ticket)));
    a.set_caps(crate::caps::Caps { unix_paths: true });
    a.open_palette();
    a.palette_insert("shell");
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::PaletteShell { .. })));
}

#[test]
fn palette_wheel_up_and_down_move_on_the_same_frame() {
    let start = Instant::now();
    let mut a = long_pick(start);
    for k in 1..30 {
        draw(&mut a, start + Duration::from_millis(16 * k));
    }
    let t0 = start + Duration::from_millis(16 * 30);
    let down = wheel_frame(&mut a, -1.0, t0);
    assert!(down > 0.0, "wheel down moves on its first frame");
    for k in 1..60 {
        draw(&mut a, t0 + Duration::from_millis(16 * k));
    }
    let settled = pos(&a);
    assert!(settled > down, "the palette glides toward the target over frames");
    let up = wheel_frame(&mut a, 1.0, t0 + Duration::from_millis(16 * 59));
    assert!(up < settled, "wheel up moves on its first frame: {settled} -> {up}");
    assert!((settled - up - down).abs() < 1.0, "one notch up and one notch down cover the same first-frame distance");
}

#[test]
fn palette_lays_out_only_visible_rows() {
    let t0 = Instant::now();
    let mut a = long_pick(t0);
    wheel_frame(&mut a, -30.0, t0);
    let p = a.nav.palette.as_ref().unwrap();
    assert!(p.rows.len() <= p.page + 1);
}

fn titles(q: &str) -> Vec<&'static str> {
    matches(q).into_iter().map(|i| ACTIONS[i].title.t()).collect()
}

#[test]
fn ranking_is_fuzzy_and_marks_the_matched_letters() {
    let rows = |q: &str, items: &[(&'static str, &'static str, &'static str)]| rank(q, items.iter().copied());
    let three = [("New tab", "", ""), ("Print", "", ""), ("Clear selection", "", "")];
    assert_eq!(rows("ntb", &three), vec![(0, vec![0..1, 4..5, 6..7])], "letters in order, gaps allowed");
    assert_eq!(rows("", &three).len(), 3);
    assert!(rows("xyz", &three).is_empty());
    let sel = rows("sel", &[("Clear selection", "", ""), ("Select all", "", "")]);
    assert_eq!(sel[0], (1, std::iter::once(0..3).collect()), "a match at a word start ranks first");
    assert_eq!(rows("dual", &[("Split Right", "", "dual pane")]), vec![(0, Vec::new())], "descriptions match without marks in the title");
    assert!(rows("dp", &[("Split Right", "", "dual pane")]).is_empty(), "scattered letters do not match descriptions");
    assert_eq!(rows("new", &[("Nouvel onglet", "New tab", "")]), vec![(0, Vec::new())], "the English title matches too");
}

#[test]
fn the_palette_sits_over_the_panels_at_half_the_window() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    a.open_palette();
    draw(&mut a, Instant::now());
    let (w, h) = a.size;
    let left = a.tabs.panels.left;
    let r = a.nav.palette.as_ref().unwrap().rect;
    assert!((r.w - w / 2.0).abs() <= 1.0, "half the window: {r:?}");
    assert!((r.x + r.w / 2.0 - (left + (w - left) / 2.0)).abs() <= 1.0, "centered over the panels: {r:?}");
    assert_eq!(r.y, a.s(TAB_H) + a.s(TOOL_H) + a.s(TOP_GAP));
    assert!(r.bottom() <= h);
}

#[test]
fn matches_rank_registered_titles() {
    assert_eq!(matches(""), (0..ACTIONS.len()).collect::<Vec<_>>());
    assert_eq!(titles("sort size")[0], "Sort By Size");
    assert!(titles("refresh")[..2].contains(&"Refresh"));
    assert!(titles("bookmark")[..2].contains(&"Toggle Folder Bookmark"));
    assert_eq!(titles("filter")[0], "Filter");
    assert!(titles("qqq").is_empty());
}

#[test]
fn commands_are_found_by_words_of_their_descriptions() {
    assert!(ACTIONS.iter().all(|a| !super::super::describe::description(a.id).is_empty()), "every command has a description");
    assert_eq!(titles("split right")[0], "Split Right", "a title match ranks first");
    assert!(titles("current panel").contains(&"Split Right"));
    assert!(titles("recycle bin").contains(&"Move to Recycle Bin"));
    assert!(titles("unzip").contains(&"Extract here"));
    assert!(titles("checksum").contains(&"Hashes…"));
    assert!(titles("trash qqq").is_empty(), "every word must match");
}

fn commands(a: &App) -> &Commands {
    a.nav.palette.as_ref().unwrap().commands.as_ref().unwrap()
}

fn headers(a: &App) -> Vec<Group> {
    commands(a).lines.iter().filter_map(|l| if let Line::Header(g) = l { Some(*g) } else { None }).collect()
}

fn item_title(a: &App, row: usize) -> String {
    let p = a.nav.palette.as_ref().unwrap();
    match &commands(a).lines[row] {
        Line::Item(k, ..) => p.titles[*k].clone(),
        Line::Header(g) => panic!("row {row} is the header of {g:?}"),
        Line::Shell(_, title) => panic!("row {row} is the shell command {title:?}"),
    }
}

#[test]
fn ctrl_shift_p_lists_commands_under_collapsible_group_headers() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    let now = Instant::now();
    a.on_event(&Event::Key { key: Key::Char('P'), mods: Mods { ctrl: true, shift: true, alt: false }, pressed: true }, now);
    assert_eq!(a.nav.palette.as_ref().map(|p| p.pick.clone()), Some(Pick::Commands));
    assert_eq!(headers(&a), Group::ALL, "every group has its header, in the order of the registry");
    assert_eq!(item_title(&a, 1), "Toggle Subfolders");
    let all = commands(&a).lines.len();
    a.run_palette_item(0, now);
    assert!(commands(&a).collapsed.contains(&Group::Quick));
    assert_eq!(commands(&a).lines[1], Line::Header(Group::Folder), "a collapsed group shows only its header");
    a.run_palette_item(0, now);
    assert_eq!(commands(&a).lines.len(), all);
}

#[test]
fn the_description_toggle_is_remembered() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    assert!(a.prefs.command_descriptions, "descriptions are shown at first");
    a.open_palette();
    a.toggle_descriptions();
    assert!(!commands(&a).descriptions && !a.prefs.command_descriptions);
    a.close_palette();
    a.open_palette();
    assert!(!commands(&a).descriptions);
    a.toggle_descriptions();
    assert!(commands(&a).descriptions && a.prefs.command_descriptions);
}

#[test]
fn a_query_ranks_commands_fuzzily_and_marks_titles() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    a.open_palette();
    a.palette_insert("tghid");
    assert!(headers(&a).is_empty(), "a query shows one flat list");
    assert_eq!(item_title(&a, 0), "Toggle Hidden Files");
    let Line::Item(_, marks, _) = &commands(&a).lines[0] else { unreachable!() };
    assert!(!marks.is_empty());
    a.palette_insert("qqqq");
    assert!(commands(&a).lines.is_empty());
}

#[test]
fn unavailable_commands_are_listed_gray_and_never_run() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    a.open_palette();
    a.palette_insert("empty recycle bin");
    assert_eq!(item_title(&a, 0), "Empty Recycle Bin");
    let Line::Item(k, ..) = commands(&a).lines[0] else { unreachable!() };
    assert!(!commands(&a).live[k]);
    a.drain_effects().for_each(drop);
    a.run_palette_item(0, Instant::now());
    assert!(a.nav.palette.is_some(), "picking a gray command keeps the palette open");
    assert!(a.drain_effects().next().is_none() && !a.search_active());
}

fn press(a: &mut App, key: Key, mods: Mods) {
    a.on_event(&Event::Key { key, mods, pressed: true }, Instant::now());
}

const NONE: Mods = Mods { ctrl: false, shift: false, alt: false };
const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };

fn rows(a: &App) -> Vec<String> {
    a.nav.palette.as_ref().expect("a palette is open").titles.clone()
}

fn pick(a: &App) -> Pick {
    a.nav.palette.as_ref().expect("a palette is open").pick.clone()
}

fn note(a: &App) -> String {
    a.tab().status_text().map(str::to_owned).unwrap_or_default()
}

fn find_command(a: &mut App, id: &str) -> usize {
    let i = crate::ui::actions::index(id).unwrap();
    a.open_palette();
    a.palette_insert(ACTIONS[i].title.t());
    let p = a.nav.palette.as_mut().unwrap();
    let k = (0..p.matches.len()).find(|&k| p.row_action(k) == Some(i)).unwrap_or_else(|| panic!("{id} is not listed"));
    p.select_row(k);
    i
}

fn caps_of(a: &App, i: usize) -> Vec<String> {
    let p = a.nav.palette.as_ref().unwrap();
    let k = p.ids.iter().position(|&j| j == i).unwrap();
    commands(a).caps[k].clone()
}

#[test]
fn shortcuts_are_added_reassigned_refused_edited_removed_and_restored_from_the_commands() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    let hidden = find_command(&mut a, "view.hidden");
    press(&mut a, Key::F(2), NONE);
    assert_eq!(pick(&a), Pick::Keys(hidden));
    assert_eq!(rows(&a), ["Change Ctrl+H", "Add shortcut", "Restore all shortcuts"]);
    press(&mut a, Key::Down, NONE);
    press(&mut a, Key::Enter, NONE);
    assert_eq!(rows(&a), ["Press the new shortcut for «Toggle Hidden Files»"]);
    a.on_event(&Event::Char('q'), Instant::now());
    assert_eq!(rows(&a).len(), 1, "typed letters are not recorded");
    press(&mut a, Key::Char('G'), CTRL);
    assert_eq!(rows(&a)[0], "Assign Ctrl+G to «Toggle Hidden Files»");
    press(&mut a, Key::Enter, NONE);
    assert_eq!(pick(&a), Pick::Commands, "the commands come back after the change");
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "Ctrl+H, Ctrl+G");
    assert_eq!(caps_of(&a, hidden), ["Ctrl+H", "Ctrl+G"], "the row shows the new keycaps");
    assert_eq!(a.nav.palette.as_ref().unwrap().row_action(a.nav.palette.as_ref().unwrap().sel), Some(hidden), "the same command stays selected");
    assert!(note(&a).starts_with("Ctrl+G runs «Toggle Hidden Files» now"), "{}", note(&a));

    press(&mut a, Key::F(2), NONE);
    assert_eq!(rows(&a), ["Change Ctrl+H", "Change Ctrl+G", "Add shortcut", "Restore default shortcut", "Restore all shortcuts"]);
    a.nav.palette.as_mut().unwrap().select_row(2);
    press(&mut a, Key::Enter, NONE);
    press(&mut a, Key::Char('T'), CTRL);
    assert_eq!(rows(&a)[0], "Reassign Ctrl+T from «Open New Tab» to «Toggle Hidden Files»", "the conflict is shown before it is applied");
    assert_eq!(a.nav.palette.as_ref().unwrap().keys[0], "«Open New Tab» is left without a shortcut");
    press(&mut a, Key::Enter, NONE);
    assert_eq!(a.settings.keymap.text_of("tab.new"), "");
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "Ctrl+H, Ctrl+G, Ctrl+T");

    press(&mut a, Key::F(2), NONE);
    a.nav.palette.as_mut().unwrap().select_row(3);
    press(&mut a, Key::Enter, NONE);
    press(&mut a, Key::Char('Q'), Mods { shift: true, ..NONE });
    assert!(rows(&a)[0].starts_with("Shift+Q cannot be used: letters"), "{:?}", rows(&a));
    press(&mut a, Key::Enter, NONE);
    assert!(rows(&a)[0].starts_with("Shift+Q cannot be used"), "Enter keeps the dialog open for refused keys");
    press(&mut a, Key::Escape, NONE);
    assert_eq!(pick(&a), Pick::Commands, "Escape returns to the commands");
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "Ctrl+H, Ctrl+G, Ctrl+T");

    press(&mut a, Key::F(2), NONE);
    press(&mut a, Key::Enter, NONE);
    assert_eq!(rows(&a).last().unwrap(), "Remove the shortcut Ctrl+H");
    press(&mut a, Key::Char('M'), CTRL);
    press(&mut a, Key::Enter, NONE);
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "Ctrl+M, Ctrl+G, Ctrl+T", "changing replaces the shortcut in place");

    press(&mut a, Key::F(2), NONE);
    press(&mut a, Key::Down, NONE);
    press(&mut a, Key::Delete, NONE);
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "Ctrl+M, Ctrl+T", "Delete removes the selected shortcut");
    assert_eq!(rows(&a)[..2], ["Change Ctrl+M", "Change Ctrl+T"]);
    press(&mut a, Key::Escape, NONE);
    assert_eq!(pick(&a), Pick::Commands);
    press(&mut a, Key::Escape, NONE);
    assert!(a.nav.palette.is_none());

    find_command(&mut a, "tab.new");
    press(&mut a, Key::F(2), NONE);
    assert_eq!(rows(&a), ["Add shortcut", "Restore default shortcut", "Restore all shortcuts"]);
    press(&mut a, Key::Down, NONE);
    press(&mut a, Key::Enter, NONE);
    assert_eq!(a.settings.keymap.text_of("tab.new"), "Ctrl+T", "the defaults come back");
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "Ctrl+M");
    assert!(note(&a).contains("«Toggle Hidden Files» keeps Ctrl+M"), "{}", note(&a));

    press(&mut a, Key::F(2), NONE);
    press(&mut a, Key::Up, NONE);
    press(&mut a, Key::Enter, NONE);
    assert_eq!(pick(&a), Pick::Setting(SettingPick::ResetKeys));
    press(&mut a, Key::Enter, NONE);
    assert_eq!(a.settings.keymap, crate::ui::keymap::defaults());
    assert_eq!(note(&a), "All commands have their default shortcuts again");
    assert_eq!(pick(&a), Pick::Commands);
}

#[test]
fn the_pencil_on_a_command_row_opens_its_shortcuts_and_skips_other_contexts() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    let now = Instant::now();
    let hidden = find_command(&mut a, "view.hidden");
    draw(&mut a, now);
    let p = a.nav.palette.as_ref().unwrap();
    let chip = keys_chip(p.rows[p.sel - p.first], a.scale);
    let (x, y) = (chip.x + chip.w / 2.0, chip.y + chip.h / 2.0);
    a.on_event(&Event::MouseMove { x, y }, now);
    assert_eq!(a.hover, Hit::PaletteKeys(a.nav.palette.as_ref().unwrap().sel));
    a.on_event(&Event::MouseDown { x, y, button: crate::input::MouseButton::Left, clicks: 1 }, now);
    a.on_event(&Event::MouseUp { x, y, button: crate::input::MouseButton::Left }, now);
    assert_eq!(pick(&a), Pick::Keys(hidden));
    press(&mut a, Key::Escape, NONE);
    let field = ACTIONS.iter().position(|x| !x.rebindable() && a.supports(x.id) && x.title.t() != "").unwrap();
    a.close_palette();
    find_command(&mut a, ACTIONS[field].id);
    press(&mut a, Key::F(2), NONE);
    assert_eq!(pick(&a), Pick::Commands, "commands of other contexts are not rebound here");
}

#[test]
fn a_group_chevron_turns_when_its_group_folds() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    let now = Instant::now();
    a.on_event(&Event::Key { key: Key::Char('P'), mods: Mods { ctrl: true, shift: true, alt: false }, pressed: true }, now);
    draw(&mut a, now);
    let angle = |a: &App, at: Instant| commands(a).turns.iter().find(|t| t.0 == Group::Quick).unwrap().1.value(at, crate::ui::address::TURN);
    assert_eq!(angle(&a, now), 90.0, "an open group points down");
    a.run_palette_item(0, now);
    let t = Instant::now();
    draw(&mut a, t);
    let mid = angle(&a, t + Duration::from_millis(50));
    assert!(mid > 0.0 && mid < 90.0, "{mid}");
    draw(&mut a, t + Duration::from_millis(400));
    assert_eq!(angle(&a, t + Duration::from_millis(400)), 0.0);
    a.animations = false;
    a.run_palette_item(0, now);
    draw(&mut a, t + Duration::from_millis(410));
    assert_eq!(angle(&a, t + Duration::from_millis(410)), 90.0, "without Animations it turns at once");
}

#[test]
fn shift_delete_in_the_shortcut_and_layout_pickers_cuts_query_text_and_plain_delete_still_removes() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    find_command(&mut a, "view.hidden");
    press(&mut a, Key::F(2), NONE);
    a.palette_insert("Change");
    press(&mut a, Key::Char('A'), CTRL);
    a.drain_effects().for_each(drop);
    press(&mut a, Key::Delete, Mods { shift: true, ..NONE });
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "Ctrl+H", "Shift+Delete keeps the shortcut");
    assert!(a.drain_effects().any(|e| matches!(e, Effect::SetClipboard(s) if s == "Change")), "it cuts the query instead");
    assert_eq!(a.nav.palette.as_ref().unwrap().field.text(), "");
    press(&mut a, Key::Delete, NONE);
    assert_eq!(a.settings.keymap.text_of("view.hidden"), "", "plain Delete still removes the highlighted shortcut");
    a.close_palette();
    a.set_layouts(vec!["home".into(), "work".into()]);
    a.ask_load_layout();
    press(&mut a, Key::Delete, Mods { shift: true, ..NONE });
    assert_eq!(a.layouts(), ["home", "work"], "Shift+Delete deletes no layout");
    press(&mut a, Key::Delete, NONE);
    assert!(a.drain_effects().any(|e| matches!(e,Effect::Layout(crate::ui::LayoutCmd::Delete(name)) if name=="home")));
    assert_eq!(a.layouts(), ["home", "work"]);
    a.set_layouts(vec!["work".into()]);
    assert_eq!(a.nav.palette.as_ref().unwrap().titles, ["work"]);
}

#[test]
fn shortcuts_give_way_to_the_title_in_a_narrow_row() {
    let a = crate::ui::harness::app(&[]);
    let (font, small) = (a.ui_font(13.0), a.ui_font(12.0));
    let mut g = Gfx::new(Mono, 1024);
    let mut w = Paint::new(&mut g, &crate::theme::LIGHT, 1.0);
    let caps = ["Ctrl+F", "Ctrl+E", "F3"].map(str::to_owned);
    let title = "Filter this folder";
    let all = w.keycaps_w(&caps, small);
    assert_eq!(caps_beside(&mut w, &caps, title, 180.0 + all, (font, small)).len(), 3);
    assert_eq!(caps_beside(&mut w, &caps, title, 179.0 + all, (font, small)).len(), 2, "the last shortcut goes first");
    assert!(caps_beside(&mut w, &caps, title, 190.0, (font, small)).is_empty());
}
