use super::*;
use crate::provider::ProviderRequest;
use crate::text::tests::Mono;
use crate::ui::Persisted;

fn t0() -> Instant {
    Instant::now()
}

fn app() -> App {
    let state = Persisted { path: Location::parse(r"C:\x").unwrap(), ..Default::default() };
    let mut app = App::new(state, Vec::new(), 0, false, 1.0, (1000, 600), t0());
    app.drain_effects().for_each(drop);
    app
}

const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };
const CTRL_ALT: Mods = Mods { ctrl: true, shift: false, alt: true };
const CTRL_SHIFT: Mods = Mods { ctrl: true, shift: true, alt: false };
const NO: Mods = Mods { ctrl: false, shift: false, alt: false };

fn key(app: &mut App, key: Key, mods: Mods) {
    app.on_event(&Event::Key { key, mods, pressed: true }, t0());
}

fn requests(app: &mut App) -> Vec<SearchRequest> {
    app.drain_effects().filter_map(|e| if let Effect::Search(r) = e { Some(r) } else { None }).collect()
}

#[test]
fn w3_review_filter_tab_cycles_focus_unless_a_key_can_be_completed() {
    let mut a = crate::ui::harness::app(&["example.txt"]);
    a.set_caps(crate::caps::Caps { unix_paths: false });
    for input in ["", "word ", "e", "s", "h"] {
        key(&mut a, Key::Char('F'), CTRL);
        a.tab_mut().filter.as_mut().unwrap().edit.set(input);
        assert_eq!(a.focus, crate::ui::Focus::Filter);
        key(&mut a, Key::Tab, NO);
        assert!(a.focus != crate::ui::Focus::Filter, "{input:?}");
        assert_eq!(a.tab().filter.as_ref().unwrap().text(), input);
    }
    for (input, expected) in [("ex", "ext:"), ("ext:tx", "ext:txt ")] {
        key(&mut a, Key::Char('F'), CTRL);
        a.tab_mut().filter.as_mut().unwrap().edit.set(input);
        key(&mut a, Key::Tab, NO);
        assert_eq!(a.focus, crate::ui::Focus::Filter);
        assert_eq!(a.tab().filter.as_ref().unwrap().text(), expected);
    }
}

#[test]
fn w3_review_new_search_and_closing_facets_drop_the_conditions() {
    let mut a = app();
    a.search_for("first");
    for next in [None, Some("second"), Some("third")] {
        if !a.search.facets_open {
            a.toggle_facets();
        }
        a.choose_search_facet(0, Some("ext:txt".into()), t0());
        a.search.date_filter = Some((20_000, 20_001));
        requests(&mut a);
        match next {
            None => a.toggle_facets(),
            Some("second") => a.search_for("second"),
            Some(text) => {
                a.close_search();
                a.open_search();
                assert!(a.search.facet_filter.iter().all(Option::is_none));
                assert!(a.search.date_filter.is_none());
                a.search_for(text);
            }
        }
        assert!(a.search.facet_filter.iter().all(Option::is_none));
        assert!(a.search.date_filter.is_none());
        assert!(requests(&mut a).iter().any(|r| matches!(r, SearchRequest::Query { text, .. } if text == next.unwrap_or("first"))));
    }
}

fn gen_of(app: &App) -> u64 {
    app.search.gen
}

fn row(name: &str, dir: &str, dir_flag: bool) -> SearchRow {
    SearchRow { name: name.as_bytes().to_vec(), dir: dir.as_bytes().to_vec(), meta: Meta { size: 7, modified: 0, created: 0, attrs: if dir_flag { attr::DIR } else { 0 } } }
}

fn page(from: u64, n: u64) -> Vec<SearchRow> {
    (from..from + n).map(|i| row(&format!("f{i}.txt"), r"C:\data", false)).collect()
}

fn frame(app: &mut App) {
    let mut g = Gfx::new(Mono, 2048);
    app.frame(&mut g, t0());
}

#[test]
fn a_search_view_rule_lays_out_results_in_a_selectable_grid() {
    let mut a = app();
    a.open_search();
    a.search.recent_open = false;
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 3, version: 0 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, 3) }, t0());
    frame(&mut a);
    let table = a.search_layout();
    assert_eq!(a.search_hit(table.list.x + table.list.w / 2.0, table.list.y + 6.0), SHit::Row(0));
    a.settings.opts.view_rules.search_grid = true;
    frame(&mut a);
    let grid = a.search_layout();
    assert!(grid.tiles > 1);
    let second = grid.cell(1, 0.0);
    let (x, y) = (second.x + second.w / 2.0, second.y + second.h / 2.0);
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, t0());
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, t0());
    assert_eq!(a.search.focus, Some(1));
    a.search.group_folder = true;
    assert!(!a.search_layout().grid);
}

#[test]
fn w3_search_result_menu_excludes_a_path_and_reruns_the_query() {
    let mut a = app();
    a.search_for("document");
    requests(&mut a);
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 1, version: 0 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: vec![row("document.txt", r"C:\x\cache", false)] }, t0());
    a.search.focus = Some(0);
    let labels = |menu: Vec<super::super::MenuItem>| {
        menu.into_iter()
            .filter_map(|m| match m {
                super::super::MenuItem::Command { label, .. } => Some(label),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(!labels(a.build_search_menu(false)).iter().any(|s| s == "Exclude from search"));
    let items = labels(a.build_search_menu(true));
    let i = items.iter().position(|s| s == "Exclude from search").unwrap();
    a.on_event(&Event::MenuCommand(i), t0());
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { gen: next, text, paths, .. }]
        if *next > gen && text == "document" && paths.rejects(br"c:\x\cache\document.txt")
            && !paths.rejects(br"C:\x\cache\document.txt.bak") && !paths.rejects(br"C:\x\cache2\document.txt")));
}

#[test]
fn w3_folders_panel_requests_counts_and_clicking_a_folder_refines_the_results() {
    let mut a = app();
    a.search_for("alpha|beta");
    requests(&mut a);
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 3, version: 0 }, t0());
    assert!(requests(&mut a).is_empty());
    a.toggle_search_folders();
    assert_eq!(requests(&mut a), [SearchRequest::Folders { gen }]);
    a.on_search_event(SearchEvent::Folders { gen, counts: vec![(br"C:\x\docs".to_vec(), 3)] }, t0());
    let sl = a.search_layout();
    let (x, y) = (sl.folders.x + 10.0, sl.folders.y + sl.header.h + 8.0);
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, t0());
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, t0());
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { paths, .. }] if paths.parent.as_ref().unwrap().as_bytes() == br"C:\x\docs"));
    a.toggle_within_results(t0());
    requests(&mut a);
    a.search_paste("ext:txt");
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { text, conditions, .. }] if text == "ext:txt" && conditions == &["alpha|beta"]));
}

#[test]
fn w3_windows_search_refinement_preserves_each_native_expression() {
    let mut a = app();
    a.set_caps(crate::caps::Caps { unix_paths: false });
    a.search_for("$ alpha OR beta");
    requests(&mut a);
    a.toggle_within_results(t0());
    requests(&mut a);
    a.search_paste("gamma");
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { text, .. }] if text == "$ (alpha OR beta) AND (gamma)"));
    a.on_search_event(SearchEvent::QueryError { gen: gen_of(&a) - 1, message: "old parse error".into() }, t0());
    assert!(a.search.phase.error().is_none());
}

#[test]
fn w3_find_similar_uses_the_selected_file_and_ignores_empty_selection() {
    let mut a = crate::ui::harness::app(&["alpha.JPG", "beta.pdf"]);
    a.run_action("search.similar", t0());
    assert!(!a.search.active);
    let view = a.tab_mut().view.as_mut().unwrap();
    view.set_selected(0, true);
    a.set_indexing(false);
    requests(&mut a);
    a.run_action("search.similar", t0());
    assert!(a.search.active);
    assert_eq!(a.search.edit.text, r#"ext:"JPG" size:1639..2457"#);
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { scope: SearchScope::Walk(folder), .. }] if folder == a.current_location()));
    frame(&mut a);
    let r = a.search.similar_chips[0].1;
    let (x, y) = (r.right() - 5.0, r.y + r.h / 2.0);
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, t0());
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, t0());
    assert_eq!(a.search.edit.text.trim(), "size:1639..2457");
}

#[test]
fn w3_facets_are_requested_only_while_open_and_the_histogram_refines_a_range() {
    let mut a = app();
    a.search_for("photo");
    requests(&mut a);
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 3, version: 0 }, t0());
    assert!(requests(&mut a).is_empty());
    a.toggle_facets();
    assert_eq!(requests(&mut a), [SearchRequest::Facets { gen, open: true }]);
    a.on_search_event(
        SearchEvent::Facets { gen, counts: crate::query_attrs::Facets { dates: vec![crate::query_attrs::DateBucket { from: 20_000, to: 20_000, count: 1 }, crate::query_attrs::DateBucket { from: 20_001, to: 20_001, count: 2 }], ..Default::default() } },
        t0(),
    );
    let r = a.search_layout().timeline;
    let y = r.y + r.h / 2.0;
    a.on_event(&Event::MouseDown { x: r.x + r.w / 4.0, y, button: MouseButton::Left, clicks: 1 }, t0());
    a.on_event(&Event::MouseUp { x: r.x + r.w * 0.75, y, button: MouseButton::Left }, t0());
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { text, conditions, .. }] if text == "photo" && conditions == &["dm:2024-10-04..2024-10-05"]));
    let gen = gen_of(&a);
    a.toggle_facets();
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Facets { gen: old, open: false }, SearchRequest::Query { text, conditions, .. }]
        if *old == gen && text == "photo" && conditions.is_empty()));
}

#[test]
fn w3_review_regex_refinement_keeps_the_edited_text_and_each_condition_separate() {
    let mut a = app();
    a.search_for("regex:^a.*b$");
    requests(&mut a);
    a.toggle_facets();
    a.choose_search_facet(2, Some("size:>4".into()), t0());
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { text, conditions, .. }]
        if text == "regex:^a.*b$" && conditions == &["size:>4"]));
    a.toggle_within_results(t0());
    requests(&mut a);
    a.search_paste("  ORANGE");
    assert!(matches!(requests(&mut a).as_slice(), [SearchRequest::Query { text, conditions, .. }]
        if text == "  ORANGE" && conditions == &["regex:^a.*b$", "size:>4"]));
}

#[test]
fn w3_review_duplicate_done_keeps_rows_and_requests_summaries_only_for_changed_results() {
    let mut a = app();
    a.search_for("photo");
    a.toggle_facets();
    a.toggle_search_folders();
    requests(&mut a);
    let gen = gen_of(&a);
    let done = |total, version| SearchEvent::Done { gen, total, version };
    let summaries = [SearchRequest::Folders { gen }, SearchRequest::Facets { gen, open: true }];
    a.on_search_event(done(1, 11), t0());
    assert_eq!(requests(&mut a), summaries);
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: vec![row("photo.jpg", r"C:\x", false)] }, t0());
    a.on_search_event(done(1, 11), t0());
    assert!(requests(&mut a).is_empty());
    assert!(a.search.rows.contains_key(&0));
    a.on_search_event(done(1, 12), t0());
    assert_eq!(requests(&mut a), summaries);
    a.on_search_event(done(2, 12), t0());
    assert_eq!(requests(&mut a), summaries);
}

#[test]
fn indexed_facets_follow_completed_queries_and_ignore_scrolling() {
    let mut a = app();
    key(&mut a, Key::Char('F'), CTRL_ALT);
    a.toggle_facets();
    let complete = |a: &mut App, version| {
        let gen = gen_of(a);
        let done = SearchEvent::Done { gen, total: 1_000_000, version };
        a.on_search_event(done, t0());
        assert_eq!(requests(a), [SearchRequest::Facets { gen, open: true }]);
        a.on_search_event(SearchEvent::Facets { gen, counts: Default::default() }, t0());
    };
    let mut unique = Vec::new();
    let mut submit = |a: &mut App| {
        let sent = requests(a);
        let [SearchRequest::Query { text, conditions, paths, scope, .. }] = sent.as_slice() else { panic!("{sent:?}") };
        assert_eq!(scope, &SearchScope::All);
        assert!(paths.is_empty());
        let key = (text.clone(), conditions.clone());
        complete(a, 1);
        if unique.contains(&key) {
            return true;
        }
        unique.push(key);
        false
    };
    assert!(!submit(&mut a));
    for ch in "report".chars() {
        a.on_event(&Event::Char(ch), t0());
        assert!(!submit(&mut a));
    }
    for filter in [Some("ext:pdf"), Some("ext:txt"), None] {
        a.choose_search_facet(0, filter.map(str::to_owned), t0());
        assert_eq!(submit(&mut a), filter.is_none());
    }
    let gen = gen_of(&a);
    for _ in 0..20 {
        a.on_event(&Event::Wheel { dx: 0.0, dy: -1000.0 }, t0());
        frame(&mut a);
        let sent = requests(&mut a);
        let [SearchRequest::Rows { from, to, .. }] = sent.as_slice() else { panic!("{sent:?}") };
        a.on_search_event(SearchEvent::Rows { gen, from: *from, rows: page(*from, to - from) }, t0());
    }
    a.toggle_facets();
    a.toggle_facets();
    assert_eq!(requests(&mut a), [SearchRequest::Facets { gen, open: false }, SearchRequest::Facets { gen, open: true }]);
    complete(&mut a, 2);
}

#[test]
fn tab_toggles_scope_only_in_search_and_keeps_the_query() {
    let mut a = app();
    a.open_folder_search();
    a.search.edit.set("mimeapps");
    let before = a.search.within.clone();
    key(&mut a, Key::Tab, NO);
    assert_ne!(a.search.within, before);
    assert_eq!(a.search.edit.text, "mimeapps");
    key(&mut a, Key::Tab, NO);
    assert_eq!(a.search.within, before);
    assert!(a.search.active);
    key(&mut a, Key::Tab, CTRL);
    assert!(!a.search.active);
}

#[test]
fn resizing_search_columns_changes_only_one_width_and_supports_overflow() {
    let mut a = app();
    a.open_folder_search();
    a.search.recent_open = false;
    let before = a.search_layout().cols;
    let (x, y) = (before[1].right(), before[1].y + 8.0);
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, t0());
    a.on_event(&Event::MouseMove { x: x + 180.0, y }, t0());
    a.on_event(&Event::MouseUp { x: x + 180.0, y, button: MouseButton::Left }, t0());
    let after = a.search_layout();
    assert_eq!(after.cols[1].w, before[1].w + 180.0);
    for i in [0, 2, 3] {
        assert_eq!(after.cols[i].w, before[i].w);
    }
    assert!(after.hthumb.w > 0.0 && after.max_x > 0.0);
    a.on_event(&Event::Wheel { dx: 10.0, dy: 0.0 }, t0());
    assert_eq!(a.search.scroll_x, a.search_layout().max_x);
    assert!(a.search_layout().cols[3].right() <= a.search_layout().list.right() + 1.0);
    assert_eq!(a.search.sort, SearchSort::default());
}

#[test]
fn double_clicking_a_column_edge_fits_the_column_to_the_visible_results() {
    let mut a = app();
    a.open_search();
    a.search.recent_open = false;
    requests(&mut a);
    let gen = gen_of(&a);
    let (name, dir) = ("a_much_longer_file_name.txt", r"C:\some\rather\deep\folder\path");
    a.on_search_event(SearchEvent::Done { gen, total: 2, version: 0 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: vec![row(name, dir, false), row("b.txt", r"C:\x", false)] }, t0());
    frame(&mut a);
    let before = a.search_layout().cols;
    let edge = |a: &App, c: usize| (a.search_layout().cols[c].right(), a.search_layout().cols[c].y + 8.0);
    let (x, y) = edge(&a, 1);
    for clicks in [1, 2] {
        a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks }, t0());
        a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, t0());
    }
    frame(&mut a);
    let after = a.search_layout().cols;
    assert_eq!(after[1].w, 20.0 + 10.0 * dir.len() as f32, "the folder column fits its longest visible folder");
    for i in [0, 2, 3] {
        assert_eq!(after[i].w, before[i].w);
    }
    let (x, y) = edge(&a, 0);
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 2 }, t0());
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, t0());
    frame(&mut a);
    assert_eq!(a.search_layout().cols[0].w, 20.0 + ICON + 8.0 + 10.0 * name.len() as f32, "the name column leaves room for the icon");
    assert_eq!(a.search.sort, SearchSort::default(), "fitting does not sort");
}

#[test]
fn result_rows_tip_the_full_name_when_cut_off_and_otherwise_type_folder_and_size() {
    let mut a = app();
    a.open_search();
    a.search.recent_open = false;
    requests(&mut a);
    let gen = gen_of(&a);
    let long = format!("a-{}.txt", "wide-".repeat(60));
    a.on_search_event(SearchEvent::Done { gen, total: 2, version: 0 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: vec![row(&long, r"C:\data", false), row("b.txt", r"C:\data", false)] }, t0());
    frame(&mut a);
    assert_eq!(a.search.elided, [0], "only the wide name is cut off");
    let ext = a.drain_effects().find_map(|e| if let Effect::TypeName(ext) = e { Some(ext) } else { None }).expect("visible rows ask for the shell type names");
    assert_eq!(ext, b"txt");
    a.on_type_name(ext, Some("Text Document".into()));
    let over = |a: &mut App, row: u64, now: Instant| {
        let r = a.search_tip_anchor(row).unwrap();
        a.on_event(&Event::MouseMove { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 }, now);
    };
    let start = t0();
    over(&mut a, 0, start);
    assert_eq!(a.tooltip(), None, "nothing shows at once");
    a.on_event(&Event::Timer, start + super::super::tooltip::DELAY);
    let tip = a.tooltip().unwrap();
    assert_eq!((tip.line.as_str(), tip.command, tip.details), (long.as_str(), None, Vec::new()));
    let next = start + super::super::tooltip::DELAY;
    over(&mut a, 1, next);
    assert_eq!(a.tooltip(), None, "moving to the next row restarts the delay");
    a.on_event(&Event::Timer, next + super::super::tooltip::DELAY);
    let tip = a.tooltip().unwrap();
    assert_eq!(tip.line, "Type: Text Document", "the shell type name arrives instead of the extension guess");
    assert_eq!(tip.details[0], r"Folder: C:\data");
    assert!(tip.details[1].starts_with("Size: "), "{:?}", tip.details);
    key(&mut a, Key::Escape, NO);
    assert_eq!(a.tooltip(), None, "closing search takes the tip along");
}

#[test]
fn search_menu_actions_use_the_result_not_the_background_folder() {
    use crate::ui::menu::Cmd;
    let mut a = app();
    a.open_folder_search();
    a.search.rows.insert(0, row("note.txt", r"D:\Found", false));
    a.search.focus = Some(0);
    a.build_search_menu(true);
    let actions: Vec<_> = a.menu.iter().filter_map(|c| if let Cmd::Search { action, .. } = c { Some(*action) } else { None }).collect();
    assert_eq!(actions, ["open", "reveal", "reveal_tab", "copy", "path", "quoted", "exclude"]);
    let path = a.menu.iter().position(|c| matches!(c, Cmd::Search { action: "path", .. })).unwrap();
    a.search.focus = None;
    a.menu_command(path, t0());
    assert!(a.drain_effects().any(|e| matches!(e, Effect::SetClipboard(s) if s == r#""D:\Found\note.txt""#)));
    let open = a.menu.iter().position(|c| matches!(c, Cmd::Search { action: "open", .. })).unwrap();
    a.menu_command(open, t0());
    assert!(a.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Open { path, .. }, .. } if path.display() == r"D:\Found\note.txt")));
    assert!(a.search.active);
}

#[test]
fn ctrl_alt_f_opens_search_and_every_keystroke_is_a_new_query() {
    let mut app = app();
    key(&mut app, Key::Char('F'), CTRL_ALT);
    assert!(app.search_active());
    let fx: Vec<Effect> = app.drain_effects().collect();
    assert!(fx.iter().any(|e| matches!(e, Effect::Title(t) if t.starts_with("Search"))));
    assert!(fx.iter().any(|e| matches!(e, Effect::Search(SearchRequest::Query { gen: 1, text, .. }) if text.is_empty())));
    app.on_event(&Event::Char('a'), t0());
    app.on_event(&Event::Char('b'), t0());
    key(&mut app, Key::Backspace, NO);
    let texts: Vec<(u64, String)> = requests(&mut app).into_iter().filter_map(|r| if let SearchRequest::Query { gen, text, .. } = r { Some((gen, text)) } else { None }).collect();
    assert_eq!(texts, [(2, "a".to_string()), (3, "ab".to_string()), (4, "a".to_string())]);
    assert_eq!(app.ime_area(), Some(app.search_layout().field));
    app.on_paste("xyz\nignored");
    assert!(matches!(&requests(&mut app)[..], [SearchRequest::Query { text, .. }] if text == "axyz"));
}

#[test]
fn only_visible_pages_are_fetched_and_stale_results_are_dropped() {
    let mut app = app();
    app.open_search();
    app.on_event(&Event::Char('f'), t0());
    requests(&mut app);
    let gen = gen_of(&app);
    app.on_search_event(SearchEvent::Done { gen: gen - 1, total: 5, version: 0 }, t0());
    assert_eq!(app.search.total, 0, "an older query does not count");
    frame(&mut app);
    assert!(requests(&mut app).is_empty(), "no rows before the total is known");
    app.on_search_event(SearchEvent::Done { gen, total: 1_000_000, version: 0 }, t0());
    frame(&mut app);
    let first = requests(&mut app);
    assert_eq!(first, [SearchRequest::Rows { gen, from: 0, to: 2 * PAGE }]);
    app.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, 2 * PAGE) }, t0());
    frame(&mut app);
    assert!(requests(&mut app).is_empty(), "loaded pages are not fetched again");
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1000.0 }, t0());
    frame(&mut app);
    let after = requests(&mut app);
    assert_eq!(after.len(), 1);
    let SearchRequest::Rows { from, to, .. } = after[0] else { panic!() };
    let (vis_from, vis_to) = app.search_range();
    assert!(from <= vis_from && to >= vis_to && to - from <= 4 * PAGE, "{from}..{to} covers {vis_from}..{vis_to}");
    app.on_search_event(SearchEvent::Rows { gen: gen - 1, from, rows: page(from, to - from) }, t0());
    assert!(!app.search.rows.contains_key(&from));
    key(&mut app, Key::End, CTRL);
    assert_eq!(app.search.focus, Some(999_999));
    frame(&mut app);
    assert!(matches!(&requests(&mut app)[..], [SearchRequest::Rows { to: 1_000_000, .. }]));
}

#[test]
fn enter_opens_and_ctrl_enter_reveals_in_the_folder() {
    let mut app = app();
    app.open_search();
    requests(&mut app);
    let gen = gen_of(&app);
    app.on_search_event(SearchEvent::Done { gen, total: 2, version: 0 }, t0());
    app.on_search_event(SearchEvent::Rows { gen, from: 0, rows: vec![row("a.txt", r"C:\data", false), row("sub", r"C:\data", true)] }, t0());
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Enter, NO);
    let opened = app.drain_effects().find_map(|e| match e {
        Effect::Provider { req: ProviderRequest::Open { path, .. }, .. } => Some(path),
        _ => None,
    });
    assert_eq!(opened, Some(crate::FsPath::parse(r"C:\data\a.txt").unwrap()));
    assert!(app.search_active());
    key(&mut app, Key::Enter, CTRL);
    assert!(!app.search_active());
    assert_eq!(app.current_location(), &Location::parse(r"C:\data").unwrap());
    let t = app.tab();
    assert_eq!(t.loading.as_ref().and_then(|l| l.select.clone()), Some(crate::listing::EntryKey::root(b"a.txt".to_vec())));
    app.open_search();
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Enter, NO);
    assert!(!app.search_active());
    assert_eq!(app.current_location(), &Location::parse(r"C:\data\sub").unwrap());
}

#[test]
fn header_clicks_switch_the_order_and_escape_closes() {
    let mut app = app();
    app.open_search();
    requests(&mut app);
    let size = app.search_layout().cols[2];
    let click = |app: &mut App| {
        let (x, y) = (size.x + size.w / 2.0, size.y + size.h / 2.0);
        app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, t0());
        app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, t0());
    };
    click(&mut app);
    assert!(matches!(&requests(&mut app)[..], [SearchRequest::Query { sort: SearchSort { key: SearchKey::Size, descending: false }, .. }]));
    click(&mut app);
    assert!(matches!(&requests(&mut app)[..], [SearchRequest::Query { sort: SearchSort { key: SearchKey::Size, descending: true }, .. }]));
    key(&mut app, Key::Escape, NO);
    assert!(!app.search_active());
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Title(t) if t.ends_with("— Flit") && !t.starts_with("Search"))));
    key(&mut app, Key::Char('F'), CTRL_ALT);
    assert!(matches!(&requests(&mut app)[..], [SearchRequest::Query { sort: SearchSort { key: SearchKey::Size, descending: true }, .. }]), "reopening asks the previous query again");
    key(&mut app, Key::Char('T'), CTRL);
    assert!(!app.search_active());
    assert_eq!(app.tabs().len(), 2);
}

#[test]
fn status_tracks_the_backend_and_numbers_are_grouped() {
    let mut app = app();
    app.open_search();
    let volumes = vec![IndexVolume { id: "C:".into(), files: 1234, state: IndexState::Scanning(0.5) }];
    app.on_search_event(SearchEvent::Status { backend: SearchBackend::Fallback, volumes: volumes.clone(), note: Some("down".into()) }, t0());
    assert_eq!((app.search.backend, &app.search.volumes), (SearchBackend::Fallback, &volumes));
    app.on_search_event(SearchEvent::QueryError { gen: gen_of(&app), message: "invalid regex".into() }, t0());
    frame(&mut app);
    assert_eq!(app.search.phase.error(), Some("invalid regex"));
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(999), "999");
    assert_eq!(thousands(1234567), "1,234,567");
}

struct Spoken(std::rc::Rc<std::cell::RefCell<Vec<String>>>);

impl crate::text::TextBackend for Spoken {
    fn shape(&mut self, text: &str, s: crate::text::FontStyle, out: &mut crate::text::ShapedText) {
        self.0.borrow_mut().push(text.to_owned());
        Mono.shape(text, s, out)
    }
    fn rasterize(&mut self, key: crate::text::GlyphKey, out: &mut crate::text::GlyphBitmap) -> bool {
        Mono.rasterize(key, out)
    }
    fn metrics(&mut self, s: crate::text::FontStyle) -> crate::text::FontMetrics {
        Mono.metrics(s)
    }
}

#[test]
fn the_status_of_a_disabled_index_names_the_page_that_turns_it_on() {
    let mut app = app();
    app.open_search();
    app.on_search_event(SearchEvent::Status { backend: SearchBackend::Off, volumes: Vec::new(), note: None }, t0());
    let page = crate::ui::SETTINGS.iter().find(|s| s.id == "advanced.indexing").unwrap().page;
    let spoken = std::rc::Rc::default();
    app.frame(&mut Gfx::new(Spoken(std::rc::Rc::clone(&spoken)), 2048), t0());
    let wanted = format!("Settings › {};", page.title());
    assert!(spoken.borrow().iter().any(|t| t.contains(&wanted)), "{wanted} in {:?}", spoken.borrow());
}

fn scope_of(app: &mut App) -> Option<SearchScope> {
    requests(app).into_iter().rev().find_map(|r| if let SearchRequest::Query { scope, .. } = r { Some(scope) } else { None })
}

#[test]
fn folder_search_runs_live_or_through_a_ready_index_and_the_chip_widens_it() {
    let mut app = app();
    let here = Location::parse(r"C:\x").unwrap();
    app.open_folder_search();
    assert!(app.search_active());
    let fx: Vec<Effect> = app.drain_effects().collect();
    assert!(fx.iter().any(|e| matches!(e, Effect::Title(t) if t == "Search in x — Flit")));
    assert!(fx.iter().any(|e| matches!(e, Effect::Search(SearchRequest::Query { scope: SearchScope::Walk(l), .. }) if *l == here)));
    assert_eq!(app.search_folder(), Some(&here));
    let ready = vec![IndexVolume { id: "C:".into(), files: 10, state: IndexState::Ready }];
    app.on_search_event(SearchEvent::Status { backend: SearchBackend::Service, volumes: ready, note: None }, t0());
    app.on_event(&Event::Char('q'), t0());
    assert_eq!(scope_of(&mut app), Some(SearchScope::Indexed(here.clone())));
    frame(&mut app);
    let chip = app.search.chip;
    assert!(chip.w > 0.0);
    app.on_event(&Event::MouseDown { x: chip.x + 2.0, y: chip.y + 2.0, button: MouseButton::Left, clicks: 1 }, t0());
    app.on_event(&Event::MouseUp { x: chip.x + 2.0, y: chip.y + 2.0, button: MouseButton::Left }, t0());
    assert_eq!(scope_of(&mut app), Some(SearchScope::All));
    assert_eq!(app.search_folder(), None);
    key(&mut app, Key::Char('F'), CTRL_SHIFT);
    assert_eq!(scope_of(&mut app), Some(SearchScope::Indexed(here.clone())));
    app.close_search();
    app.on_search_event(SearchEvent::Status { backend: SearchBackend::Fallback, volumes: Vec::new(), note: None }, t0());
    app.open_folder_search();
    assert_eq!(scope_of(&mut app), Some(SearchScope::Walk(here)), "an index that stopped while the search was closed is not asked");
    key(&mut app, Key::Char('F'), CTRL_ALT);
    assert_eq!(scope_of(&mut app), Some(SearchScope::All));
    app.close_search();
    let zip = Location::parse(r"C:\x\pack.zip\docs").unwrap();
    app.navigate(zip.clone(), t0());
    key(&mut app, Key::Char('F'), CTRL_SHIFT);
    assert_eq!(scope_of(&mut app), Some(SearchScope::Walk(zip)), "the index does not reach inside archives");
}

#[test]
fn live_results_stream_in_and_keep_old_rows_until_new_ones_arrive() {
    let mut app = app();
    app.open_folder_search();
    requests(&mut app);
    let gen = gen_of(&app);
    app.on_search_event(SearchEvent::Found { gen, total: 2, folders: 3, done: false, source: SearchSource::Walk, warning: None }, t0());
    app.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, 2) }, t0());
    assert!(matches!(app.search.phase, SearchPhase::Streaming));
    app.on_search_event(SearchEvent::Found { gen, total: 5, folders: 9, done: false, source: SearchSource::Walk, warning: None }, t0());
    assert!(app.search.row(1).is_some(), "rows stay visible while the walk goes on");
    frame(&mut app);
    assert_eq!(requests(&mut app), [SearchRequest::Rows { gen, from: 0, to: 5 }]);
    app.on_search_event(SearchEvent::Found { gen, total: 5, folders: 12, done: true, source: SearchSource::Walk, warning: None }, t0());
    assert!(!matches!(app.search.phase, SearchPhase::Streaming) && app.search.elapsed.is_some());
    assert_eq!(app.search.folders, 12);
}

#[test]
fn out_of_range_pages_cannot_overwrite_search_rows() {
    for from in [2, u64::MAX] {
        let mut app = app();
        app.open_search();
        let gen = gen_of(&app);
        app.on_search_event(SearchEvent::Done { gen, total: 3, version: 1 }, t0());
        app.on_search_event(SearchEvent::Rows { gen, from: 2, rows: page(2, 1) }, t0());
        assert_eq!(app.search.rows.len(), 1);
        app.on_search_event(SearchEvent::Rows { gen, from, rows: page(0, 2) }, t0());
        assert!(matches!(app.search.phase, SearchPhase::Failed(_)));
        assert_eq!(app.search.rows.len(), 1);
        assert!(app.search.rows.get(&2).is_some_and(|row| row.name == page(2, 1)[0].name));
        app.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, 1) }, t0());
        assert_eq!(app.search.rows.len(), 1);
    }
}

#[test]
fn grouped_results_get_a_header_line_per_folder() {
    let mut app = app();
    app.open_search();
    app.run_action("search.group_folder", t0());
    requests(&mut app);
    let gen = gen_of(&app);
    app.on_search_event(SearchEvent::Done { gen, total: 4, version: 0 }, t0());
    app.on_search_event(SearchEvent::Groups { gen, starts: vec![0, 2] }, t0());
    let rows = vec![row("a.txt", r"C:\one", false), row("b.txt", r"C:\one", false), row("c.txt", r"C:\two", false), row("d.txt", r"C:\two", false)];
    app.on_search_event(SearchEvent::Rows { gen, from: 0, rows }, t0());
    let s = &app.search;
    assert_eq!(s.lines(), 6);
    assert_eq!((0..6).map(|l| s.line_at(l)).collect::<Vec<_>>(), [SLine::Header(0), SLine::Row(0), SLine::Row(1), SLine::Header(1), SLine::Row(2), SLine::Row(3)]);
    assert_eq!((0..4).map(|r| s.line_of_row(r)).collect::<Vec<_>>(), [1, 2, 4, 5]);
    assert_eq!(s.group_len(1), 2);
    for starts in [vec![1, 2], vec![0, 3, 2], vec![0, 2, 2], vec![0, 4]] {
        app.on_search_event(SearchEvent::Groups { gen, starts: starts.clone() }, t0());
        assert!(app.search.groups.is_empty(), "{starts:?} must be ascending from the first row and inside the results");
        app.on_search_event(SearchEvent::Groups { gen, starts: vec![0, 2] }, t0());
        assert_eq!(app.search.groups, [0, 2]);
    }
    frame(&mut app);
    let l = app.search_layout();
    let y = l.list.y + l.row_h * 3.5;
    assert_eq!(app.search_hit(l.list.x + 50.0, y), SHit::Group(1));
    app.on_event(&Event::MouseDown { x: l.list.x + 50.0, y, button: MouseButton::Left, clicks: 2 }, t0());
    assert!(!app.search_active());
    assert_eq!(app.tab().location(), &Location::parse(r"C:\two").unwrap());
}

#[test]
fn hidden_tag_queries_stay_in_history_without_breaking_recent_selection() {
    let mut app = app();
    let history = vec!["tag:Work".into(), "portable-tag:Holiday".into(), "report".into()];
    app.set_search_history(history.clone());
    app.set_tags_enabled(false);
    app.open_search();
    frame(&mut app);
    assert_eq!(app.facet_count(), 3);
    assert_eq!(app.search.recent_rects.len(), 1);
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Enter, NO);
    assert_eq!(app.search_text(), "report");
    app.set_tags_enabled(true);
    assert_eq!(app.facet_count(), 4);
    assert_eq!(app.search_history(), history);
}

#[test]
fn every_edit_of_the_search_history_is_offered_to_other_windows() {
    fn sent(app: &mut App) -> Vec<Vec<String>> {
        app.drain_effects().filter_map(|e| if let Effect::SearchHistory(h) = e { Some(h) } else { None }).collect()
    }
    let mut app = app();
    app.set_search_history(vec!["old".into(), "older".into()]);
    assert!(sent(&mut app).is_empty(), "a received history is not sent back");
    app.open_search();
    frame(&mut app);
    key(&mut app, Key::Up, NO);
    key(&mut app, Key::Delete, Mods { shift: true, ..NO });
    assert_eq!(sent(&mut app), [["old"]]);
    assert_eq!(app.search.recent_sel, Some(0));
    app.set_search_history(vec!["elsewhere".into()]);
    assert_eq!(app.search.recent_sel, None, "the selection does not outlive the list it pointed into");
    key(&mut app, Key::Delete, Mods { shift: true, ..NO });
    app.on_event(&Event::Char('q'), t0());
    app.close_search();
    app.open_search();
    app.close_search();
    assert_eq!(sent(&mut app), [["q", "elsewhere"]], "closing the search again changes nothing");
    app.clear_search_history();
    assert_eq!(sent(&mut app), [Vec::<String>::new()]);
}

#[test]
fn past_queries_are_offered_while_the_field_is_empty() {
    let mut app = app();
    app.set_search_history(vec!["old".into(), String::new(), "  ".into()]);
    assert_eq!(app.search_history(), ["old"]);
    app.open_search();
    for c in "fresh".chars() {
        app.on_event(&Event::Char(c), t0());
    }
    app.close_search();
    assert_eq!(app.search_history(), ["fresh", "old"]);
    app.open_search();
    for _ in 0..5 {
        key(&mut app, Key::Backspace, NO);
    }
    assert_eq!(app.search.recent(app.tags_enabled()), [0, 1]);
    frame(&mut app);
    assert_eq!(app.search.recent_rects.len(), 2);
    requests(&mut app);
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Enter, NO);
    assert_eq!(app.search_text(), "old");
    assert!(matches!(&requests(&mut app)[..], [SearchRequest::Query { text, .. }] if text == "old"));
    assert!(app.search.recent(app.tags_enabled()).is_empty());
    app.run_action("search.clear_history", t0());
    assert!(app.search_history().is_empty());
}

#[test]
#[ignore]
fn bench_grouped_search_frames() {
    let mut app = App::new(Persisted { path: Location::parse(r"C:\x").unwrap(), ..Default::default() }, Vec::new(), 0, false, 1.0, (1400, 900), t0());
    let mut gfx = Gfx::new(Mono, 2048);
    app.open_search();
    app.run_action("search.group_folder", t0());
    let gen = gen_of(&app);
    let total = 100_000u64;
    app.on_search_event(SearchEvent::Done { gen, total, version: 0 }, t0());
    app.on_search_event(SearchEvent::Groups { gen, starts: (0..total).step_by(7).collect() }, t0());
    let rows = |from: u64| (from..from + 64).map(|k| row(&format!("f{k}.txt"), &format!(r"C:\data\d{}", k / 7), false)).collect::<Vec<_>>();
    let mut times = Vec::new();
    for k in 0..200u64 {
        let from = (k * 487) % (total - 64);
        app.search.scroll = app.search.line_of_row(from) as f64 * app.layout.row_h as f64;
        app.on_search_event(SearchEvent::Rows { gen, from, rows: rows(from) }, t0());
        let t = Instant::now();
        app.frame(&mut gfx, t0());
        times.push(t.elapsed());
    }
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    eprintln!("BENCH grouped search results, {total} rows in {} folders: frame median {:.3} ms p99 {:.3} ms", total.div_ceil(7), ms(times[100]), ms(times[197]));
}

#[test]
fn results_ask_the_system_for_their_icons_and_folder_headers_for_folder_icons() {
    let mut app = app();
    app.open_search();
    app.run_action("search.group_folder", t0());
    requests(&mut app);
    let gen = gen_of(&app);
    app.on_search_event(SearchEvent::Done { gen, total: 3, version: 0 }, t0());
    app.on_search_event(SearchEvent::Groups { gen, starts: vec![0] }, t0());
    let rows = vec![row("a.txt", r"C:\one", false), row("b.txt", r"C:\one", false), row("sub", r"C:\one", true)];
    app.on_search_event(SearchEvent::Rows { gen, from: 0, rows }, t0());
    app.drain_effects().for_each(drop);
    frame(&mut app);
    let asked: Vec<(String, crate::ui::IconKind)> = app.drain_effects().filter_map(|e| if let Effect::Icon(r) = e { Some((r.path.display().into_owned(), r.kind)) } else { None }).collect();
    assert!(asked.contains(&(r"C:\one\a.txt".to_owned(), crate::ui::IconKind::Type)), "{asked:?}");
    assert!(!asked.iter().any(|(p, _)| p == r"C:\one\b.txt"), "one request per extension: {asked:?}");
    assert!(asked.iter().any(|(_, k)| *k == crate::ui::IconKind::Folder), "{asked:?}");
    frame(&mut app);
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Icon(_))), "pending icons are asked once");
}

#[test]
fn the_search_box_picks_words_and_has_an_editing_menu() {
    let mut app = app();
    key(&mut app, Key::Char('F'), CTRL_ALT);
    "alpha beta".chars().for_each(|c| app.on_event(&Event::Char(c), t0()));
    let mut g = crate::text::Gfx::new(Mono, 1024);
    app.frame(&mut g, t0());
    let f = app.search_layout().field;
    let (x, y) = (f.right() - 8.0, f.y + f.h / 2.0);
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 2 }, t0());
    app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, t0());
    app.frame(&mut g, t0());
    assert_eq!(&app.search.edit.text[app.search.edit.selection()], "beta");
    app.drain_effects().for_each(drop);
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Right, clicks: 1 }, t0());
    let menu = app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m.menu) } else { None }).expect("a menu on the box");
    assert_eq!(menu.iter().filter(|i| matches!(i, crate::ui::MenuItem::Command { .. })).count(), 6);
    app.on_event(&Event::MenuCommand(2), t0());
    assert!(app.drain_effects().any(|e| matches!(e, Effect::SetClipboard(s) if s == "beta")));
    app.on_event(&Event::MenuCommand(4), t0());
    assert_eq!(app.search.edit.text, "alpha ");
    assert!(app.search_active());
}

#[test]
fn dragging_after_a_double_click_in_the_search_box_goes_by_whole_words() {
    let mut app = app();
    key(&mut app, Key::Char('F'), CTRL_ALT);
    "alpha beta".chars().for_each(|c| app.on_event(&Event::Char(c), t0()));
    let mut g = crate::text::Gfx::new(Mono, 1024);
    app.frame(&mut g, t0());
    let f = app.search_layout().field;
    let (x, y) = (f.right() - 8.0, f.y + f.h / 2.0);
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 2 }, t0());
    app.frame(&mut g, t0());
    app.on_event(&Event::MouseMove { x: f.x, y }, t0());
    app.frame(&mut g, t0());
    app.on_event(&Event::MouseUp { x: f.x, y, button: MouseButton::Left }, t0());
    assert_eq!(&app.search.edit.text[app.search.edit.selection()], "alpha beta");
    assert_eq!(app.search.edit.caret, 0, "the caret follows the pointer to the start of the word");
    app.on_event(&Event::MouseMove { x, y }, t0());
    app.frame(&mut g, t0());
    assert_eq!(app.search.edit.caret, 0, "moving after the release changes nothing");
}

#[test]
fn a_finger_scrolls_search_results_both_ways_and_a_flick_glides_on() {
    let mut a = app();
    a.open_search();
    a.search.recent_open = false;
    a.on_event(&Event::Char('f'), t0());
    requests(&mut a);
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 2 * PAGE, version: 0 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, 2 * PAGE) }, t0());
    a.search.widths = Some([500.0, 500.0, 200.0, 200.0]);
    let start = t0();
    a.frame(&mut Gfx::new(Mono, 2048), start);
    let sl = a.search_layout();
    assert!(sl.max_x > 100.0);
    let (x, y) = (sl.list.x + sl.list.w / 2.0, sl.list.bottom() - 30.0);
    let end = a.touch_swipe((x, y), (x - 80.0, y - 120.0), start + Duration::from_secs(1));
    assert!((a.search.scroll - 120.0).abs() <= 1.0 && (a.search.scroll_x - 80.0).abs() <= 1.0, "the results follow the finger: {} {}", a.search.scroll, a.search.scroll_x);
    assert!(a.search.active && a.search.drag == SDrag::None);
    a.touch_flick(end, |a| a.search.scroll as f32);
    let row = |a: &App| match a.search_hit(x, y) {
        SHit::Row(r) => r,
        h => panic!("{h:?}"),
    };
    let r = row(&a);
    a.touch_tap((x, y), end + Duration::from_secs(10));
    assert_eq!(a.search.focus, Some(r), "a tap picks the row like a click");
}

fn unix_search() -> App {
    let mut a = app();
    a.caps = crate::caps::Caps { unix_paths: true };
    a.open_folder_search();
    a.on_event(&Event::Key { key: Key::Char('F'), mods: NO, pressed: false }, t0());
    a.search.edit.set("alpha");
    a.search.edit.select_all();
    frame(&mut a);
    a.drain_effects().for_each(drop);
    a
}

fn middle(a: &mut App, x: f32, y: f32) -> Option<crate::ui::PrimaryPaste> {
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Middle, clicks: 1 }, t0());
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Middle }, t0());
    frame(a);
    a.drain_effects().find_map(|e| if let Effect::PastePrimary(paste) = e { Some(paste) } else { None })
}

#[test]
fn a_middle_click_in_the_search_field_pastes_the_primary_selection_where_it_lands() {
    let mut a = unix_search();
    let field = a.search_layout().field;
    let paste = middle(&mut a, field.right() - 20.0, field.y + field.h / 2.0).expect("the field asks for the primary selection");
    frame(&mut a);
    a.on_event(&Event::PrimaryPasted(paste, "X".into()), t0());
    assert_eq!(a.search.edit.text, "alphaX", "inserted at the click, not over the selected query");
    assert!(requests(&mut a).iter().any(|r| matches!(r, SearchRequest::Query { text, .. } if text == "alphaX")), "the pasted query is searched");
}

#[test]
fn a_middle_click_outside_the_search_field_or_on_windows_pastes_nothing() {
    let mut a = unix_search();
    let list = a.search_layout().list;
    assert!(middle(&mut a, list.x + list.w / 2.0, list.y + list.h / 2.0).is_none(), "the results keep the middle button for themselves");
    assert_eq!(a.search.edit.text, "alpha");
    let mut w = app();
    w.open_folder_search();
    frame(&mut w);
    w.drain_effects().for_each(drop);
    let field = w.search_layout().field;
    assert!(middle(&mut w, field.right() - 20.0, field.y + field.h / 2.0).is_none(), "Windows has no primary selection");
}

#[test]
fn primary_reply_in_search_keeps_the_click_and_skips_a_reopened_search() {
    let mut a = unix_search();
    let list = a.search_layout().list;
    let field = a.search_layout().field;
    a.on_event(&Event::MouseDown { x: list.x + list.w * 0.5, y: list.y + list.h * 0.5, button: MouseButton::Left, clicks: 1 }, t0());
    a.on_event(&Event::MouseUp { x: list.x + list.w * 0.5, y: list.y + list.h * 0.5, button: MouseButton::Left }, t0());
    let start = if a.search.chip.w > 0.0 { a.search.chip.right() + 8.0 } else { field.x + 32.0 };
    let paste = middle(&mut a, start + 20.0, field.y + field.h * 0.5).unwrap();
    assert!(a.search.recent_open);
    key(&mut a, Key::End, NO);
    a.on_event(&Event::PrimaryPasted(paste, "X".into()), t0());
    assert_eq!(a.search_text(), "alXpha");
    let stale = middle(&mut a, start + 20.0, field.y + field.h * 0.5).unwrap();
    a.close_search();
    a.open_search();
    a.on_event(&Event::PrimaryPasted(stale, "late".into()), t0());
    assert_eq!(a.search_text(), "alXpha");
}

#[test]
fn w3_sys_only_exact_saved_history_entries_can_be_opened_by_a_search_link() {
    let mut a = app();
    a.set_search_history(vec!["quarterly reports".to_owned()]);
    assert!(!a.open_saved_search("quarterly"));
    assert!(!a.search_active());
    assert!(a.open_saved_search("quarterly reports"));
    assert!(a.search_active());
    assert_eq!(a.search_text(), "quarterly reports");
}

#[test]
fn partial_shell_results_remain_pageable_after_a_provider_error() {
    let mut a = app();
    a.open_search();
    a.on_event(&Event::Char('f'), t0());
    requests(&mut a);
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Found { gen, total: 2 * PAGE, folders: 0, done: true, source: SearchSource::Shell, warning: Some("provider stopped".into()) }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, PAGE) }, t0());
    frame(&mut a);
    assert_eq!(requests(&mut a), [SearchRequest::Rows { gen, from: PAGE, to: 2 * PAGE }]);
    a.on_search_event(SearchEvent::Rows { gen, from: PAGE, rows: page(PAGE, PAGE) }, t0());
    frame(&mut a);
    assert_eq!(a.search.rows.len(), (2 * PAGE) as usize);
    assert_eq!(a.search.phase.error(), Some("provider stopped"));
    assert!(requests(&mut a).is_empty());
}

#[test]
fn rejected_pages_finish_the_current_request_and_allow_a_new_search() {
    let mut a = app();
    a.open_search();
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 3, version: 1 }, t0());
    a.request_visible_pages();
    assert!(a.search.requested.contains(&0));
    requests(&mut a);
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, 4) }, t0());
    for _ in 0..3 {
        a.request_visible_pages();
    }
    assert!(a.search.rows.is_empty());
    assert!(a.search.requested.is_empty());
    assert!(a.search.phase.error().is_some());
    assert!(requests(&mut a).is_empty());
    a.search_query(t0());
    let next = gen_of(&a);
    a.on_search_event(SearchEvent::QueryError { gen, message: "old response".into() }, t0());
    a.on_search_event(SearchEvent::Done { gen: next, total: 3, version: 1 }, t0());
    a.request_visible_pages();
    assert!(a.search.phase.error().is_none());
    assert!(a.search.requested.contains(&0));
}

#[test]
fn accessibility_only_opens_loaded_search_rows_for_the_current_query() {
    use crate::a11y::Role;
    let mut a = crate::ui::harness::app(&["hidden.txt"]);
    let old = a.accessibility().by_name("hidden.txt").unwrap().id;
    a.open_search();
    a.on_event(&Event::Invoke(old), t0());
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Open { .. }, .. })));
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 3, version: 0 }, t0());
    frame(&mut a);
    let empty = a.accessibility();
    assert!(empty.by_name("hidden.txt").is_none());
    assert!(empty.nodes.iter().any(|n| n.role == Role::Edit));
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: vec![row("same", r"C:\a", false), row("same", r"C:\b", false)] }, t0());
    a.search.sort.key = SearchKey::Folder;
    a.search.group_folder = true;
    a.search.groups = vec![0, 1];
    frame(&mut a);
    let tree = a.accessibility();
    let ids: Vec<_> = tree.nodes.iter().filter(|n| n.name == "same").map(|n| n.id).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    a.on_event(&Event::A11ySelect(ids[1]), t0());
    assert_eq!(a.search.focus, Some(1));
    a.on_event(&Event::Invoke(ids[1]), t0());
    assert!(a.drain_effects().any(|e| matches!(e,Effect::Provider {req:ProviderRequest::Open{path,..},..} if path.as_bytes()==br"C:\b\same")));
    a.search_for("changed");
    a.on_event(&Event::Invoke(ids[0]), t0());
    assert!(!a.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Open { .. }, .. })));
}

#[test]
fn configuration_replaces_active_and_closed_queries() {
    let mut a = app();
    a.open_search();
    let first = gen_of(&a);
    requests(&mut a);
    a.set_indexing(false);
    assert!(matches!(requests(&mut a).as_slice(),[SearchRequest::Indexing(false),SearchRequest::Query {gen,..}] if *gen>first));
    a.set_indexing(true);
    let gen = gen_of(&a);
    requests(&mut a);
    a.on_search_event(SearchEvent::Done { gen, total: 2 * PAGE, version: 1 }, t0());
    a.request_visible_pages();
    assert!(a.search.requested.contains(&0));
    a.close_search();
    a.set_search_exclusions(vec![Location::Local(crate::FsPath::parse(r"C:\hidden").unwrap())]);
    a.open_search();
    assert!(gen_of(&a) > gen);
    a.on_search_event(SearchEvent::QueryError { gen: gen_of(&a), message: "failed".into() }, t0());
    assert_eq!(a.search_finished(), Some(0));
}

#[test]
fn closing_cancels_the_query_and_reopening_asks_again_from_the_same_place() {
    let mut a = app();
    a.open_search();
    a.on_event(&Event::Char('f'), t0());
    let total = 50 * PAGE;
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total, version: 1 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, PAGE) }, t0());
    frame(&mut a);
    a.search.scroll = 900.0;
    a.search.focus = Some(30);
    requests(&mut a);
    a.close_search();
    assert_eq!(requests(&mut a), [SearchRequest::Close]);
    a.close_search();
    assert!(requests(&mut a).is_empty());
    a.open_search();
    assert!(matches!(requests(&mut a)[..], [SearchRequest::Query { gen: next, .. }] if next == gen + 1));
    frame(&mut a);
    assert!(requests(&mut a).is_empty(), "pages wait for the new result");
    assert!(a.search.row(3).is_some());
    a.on_search_event(SearchEvent::Done { gen, total: 1, version: 1 }, t0());
    a.on_search_event(SearchEvent::Done { gen: gen + 1, total, version: 1 }, t0());
    frame(&mut a);
    assert_eq!((a.search.scroll, a.search.focus), (900.0, Some(30)));
    assert!(requests(&mut a).iter().all(|r| matches!(r, SearchRequest::Rows { gen: asked, .. } if *asked == gen + 1)));
    a.close_search();
    a.search_for("other");
    let queries = requests(&mut a);
    assert!(matches!(&queries[..], [SearchRequest::Close, SearchRequest::Query { text, .. }] if text == "other"), "{queries:?}");
    assert_eq!((a.search.scroll, a.search.focus, a.search.total), (0.0, None, 0));
}

fn found(a: &mut App, rows: Vec<SearchRow>) {
    let gen = gen_of(a);
    a.on_search_event(SearchEvent::Done { gen, total: rows.len() as u64, version: 0 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows }, t0());
    frame(a);
    a.drain_effects().for_each(drop);
}

#[test]
fn an_empty_result_says_why_the_search_failed_on_screen_and_to_screen_readers() {
    use crate::a11y::Role;
    let mut a = app();
    a.open_search();
    let status = |a: &mut App| a.accessibility().nodes.iter().find(|n| n.role == Role::Status).map(|n| n.name.clone());
    assert_eq!(status(&mut a), None, "nothing is said before an answer arrives");
    a.on_search_event(SearchEvent::QueryError { gen: gen_of(&a), message: "The service did not answer".into() }, t0());
    frame(&mut a);
    assert_eq!(status(&mut a).as_deref(), Some("The service did not answer"));
    a.search_query(t0());
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 0, version: 0 }, t0());
    frame(&mut a);
    assert_eq!(status(&mut a).as_deref(), Some(S::SearchNoMatch.t()));
}

#[test]
fn a_long_search_error_wraps_inside_the_result_list() {
    let mut a = app();
    a.on_event(&Event::Resized { width: 480, height: 600 }, t0());
    a.open_search();
    let message = "unavailable ".repeat(12);
    a.on_search_event(SearchEvent::QueryError { gen: gen_of(&a), message }, t0());
    let mut g = Gfx::new(Mono, 2048);
    a.frame(&mut g, t0());
    let list = a.search_layout().list;
    let glyphs: Vec<_> = g.dl.instances.iter().filter(|i| i.rect[2] == 6.0 && i.rect[3] == 8.0 && i.rect[1] > list.y && i.rect[1] < list.bottom() && i.rect[0] >= list.x).collect();
    assert!(glyphs.len() > 100, "the whole message is drawn, {} glyphs", glyphs.len());
    assert!(glyphs.iter().all(|i| i.rect[0] + i.rect[2] <= list.right()));
}

#[test]
fn the_menu_keys_open_the_menu_of_the_focused_result() {
    use crate::ui::menu::Cmd;
    const SHIFT: Mods = Mods { ctrl: false, shift: true, alt: false };
    for (pressed, mods) in [(Key::Apps, NO), (Key::F(10), SHIFT)] {
        let mut a = app();
        a.open_search();
        found(&mut a, page(0, 3));
        key(&mut a, Key::Down, NO);
        key(&mut a, Key::Down, NO);
        key(&mut a, pressed, mods);
        assert!(a.drain_effects().any(|e| matches!(e, Effect::ShellMenu(_))));
        assert!(a.menu.iter().any(|c| matches!(c, Cmd::Search { action: "copy", location, .. } if location.display() == r"C:\data\f1.txt")));
    }
}

#[test]
fn ctrl_c_copies_the_focused_result_unless_query_text_is_selected() {
    let mut a = app();
    a.search_for("f");
    a.search.edit.move_to(1, false);
    found(&mut a, page(0, 3));
    key(&mut a, Key::Char('C'), CTRL);
    assert_eq!(a.drain_effects().count(), 0, "no result is focused");
    key(&mut a, Key::Down, NO);
    key(&mut a, Key::Char('C'), CTRL);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::SetClipboardFiles { paths, cut: false } if paths[0].display() == r"C:\data\f0.txt")));
    a.search.edit.select_all();
    key(&mut a, Key::Char('C'), CTRL);
    assert!(a.drain_effects().any(|e| matches!(e, Effect::SetClipboard(s) if s == "f")));
}

#[test]
fn the_window_opened_on_all_drives_can_be_narrowed_to_the_current_folder() {
    let mut a = app();
    key(&mut a, Key::Char('F'), CTRL_ALT);
    assert_eq!(scope_of(&mut a), Some(SearchScope::All));
    key(&mut a, Key::Tab, NO);
    assert_eq!(scope_of(&mut a), Some(SearchScope::Walk(Location::parse(r"C:\x").unwrap())));
}

fn named(names: &[&str]) -> Vec<SearchRow> {
    names.iter().map(|name| row(name, r"C:\data", false)).collect()
}

fn opened(a: &mut App) -> Option<String> {
    a.drain_effects().find_map(|e| match e {
        Effect::Provider { req: ProviderRequest::Open { path, .. }, .. } => Some(path.display().into_owned()),
        _ => None,
    })
}

#[test]
fn the_chosen_result_stays_chosen_when_others_appear_before_it() {
    let live = |gen, total| SearchEvent::Found { gen, total, folders: 1, done: false, source: SearchSource::Walk, warning: None };
    let indexed = |gen, total| SearchEvent::Done { gen, total, version: total };
    for event in [&live as &dyn Fn(u64, u64) -> SearchEvent, &indexed] {
        let mut a = app();
        a.search_for("report");
        let gen = gen_of(&a);
        a.on_search_event(event(gen, 2), t0());
        a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: named(&["a.txt", "chosen.txt"]) }, t0());
        a.search.recent_open = false;
        key(&mut a, Key::Down, NO);
        key(&mut a, Key::Down, NO);
        a.drain_effects().for_each(drop);
        a.on_search_event(event(gen, 3), t0());
        key(&mut a, Key::Enter, NO);
        assert_eq!(opened(&mut a).as_deref(), Some(r"C:\data\chosen.txt"), "between the new total and its rows");
        a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: named(&["a.txt", "b.txt", "chosen.txt"]) }, t0());
        assert_eq!(a.search.focus, Some(2));
        assert!(a.search.picked(2) && !a.search.picked(1));
        key(&mut a, Key::Enter, NO);
        assert_eq!(opened(&mut a).as_deref(), Some(r"C:\data\chosen.txt"));
        key(&mut a, Key::Up, NO);
        key(&mut a, Key::Enter, NO);
        assert_eq!(opened(&mut a).as_deref(), Some(r"C:\data\b.txt"));
    }
}

#[test]
fn a_chosen_result_that_disappears_is_not_exchanged_for_another_file() {
    let mut a = app();
    a.search_for("report");
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 3, version: 1 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: named(&["a.txt", "b.txt", "chosen.txt"]) }, t0());
    a.search.recent_open = false;
    key(&mut a, Key::End, CTRL);
    a.on_search_event(SearchEvent::Done { gen, total: 2, version: 2 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: named(&["a.txt", "b.txt"]) }, t0());
    assert!(!(0..2).any(|row| a.search.picked(row)), "another file is not shown as chosen");
    a.drain_effects().for_each(drop);
    key(&mut a, Key::Enter, NO);
    assert_eq!(opened(&mut a).as_deref(), Some(r"C:\data\chosen.txt"));
    assert_eq!(a.search_target().unwrap().0.display(), r"C:\data\chosen.txt");
    key(&mut a, Key::Up, NO);
    key(&mut a, Key::Enter, NO);
    assert_eq!(opened(&mut a).as_deref(), Some(r"C:\data\a.txt"));
}

#[test]
fn a_result_picked_before_the_new_rows_arrive_is_the_one_on_screen() {
    let mut a = app();
    a.search_for("report");
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 2, version: 1 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: named(&["a.txt", "c.txt"]) }, t0());
    a.close_search();
    a.open_search();
    a.search.recent_open = false;
    frame(&mut a);
    let second = a.search_layout().cell(1, 0.0);
    a.on_event(&Event::MouseDown { x: second.x + 20.0, y: second.y + 5.0, button: MouseButton::Left, clicks: 1 }, t0());
    assert_eq!(a.search.focus, Some(1));
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 3, version: 2 }, t0());
    a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: named(&["a.txt", "b.txt", "c.txt"]) }, t0());
    assert_eq!(a.search.focus, Some(2));
}

#[test]
fn a_refresh_of_the_index_keeps_the_rows_below_the_first_page_on_screen() {
    let mut a = app();
    a.search_for("f");
    let gen = gen_of(&a);
    let total = 200 * PAGE;
    a.on_search_event(SearchEvent::Done { gen, total, version: 1 }, t0());
    a.search.scroll = 100.0 * PAGE as f64 * f64::from(a.search_layout().row_h);
    frame(&mut a);
    let answer = |a: &mut App| {
        for r in requests(a) {
            if let SearchRequest::Rows { gen, from, to } = r {
                a.on_search_event(SearchEvent::Rows { gen, from, rows: page(from, to - from) }, t0());
            }
        }
    };
    answer(&mut a);
    let shown = a.search_row_range().0;
    let name = |a: &App| a.search.row(shown).map(|r| r.name.clone());
    let first = name(&a);
    assert!(first.is_some());
    for version in 2..5 {
        a.on_search_event(SearchEvent::Done { gen, total, version }, t0());
        a.on_search_event(SearchEvent::Rows { gen, from: 0, rows: page(0, PAGE) }, t0());
        assert_eq!(name(&a), first, "version {version}");
        assert!(a.accessible_search_id(shown).is_some());
    }
    frame(&mut a);
    let asked = requests(&mut a);
    assert!(asked.iter().any(|r| matches!(r, SearchRequest::Rows { from, to, .. } if (*from..*to).contains(&shown))), "{asked:?}");
    a.on_search_event(SearchEvent::Rows { gen, from: shown / PAGE * PAGE, rows: vec![row("newer.txt", r"C:\data", false); PAGE as usize] }, t0());
    assert_eq!(name(&a).as_deref(), Some(&b"newer.txt"[..]));
    a.search.set_focus(Some(shown));
    for step in 1..100 {
        a.search.scroll = step as f64 * PAGE as f64 * f64::from(a.search_layout().row_h);
        frame(&mut a);
        answer(&mut a);
        a.on_search_event(SearchEvent::Done { gen, total, version: 5 + step }, t0());
    }
    assert!(a.search.stale.len() <= KEEP_ROWS + 8 * PAGE as usize, "{} old rows", a.search.stale.len());
    assert_eq!(a.search_target().unwrap().0.display(), r"C:\data\newer.txt", "scrolling away does not lose the chosen file");
}

#[test]
fn a_page_cut_next_to_the_chosen_result_is_loaded_again() {
    let pages = 200;
    let show = |a: &mut App, page_shown: u64| {
        a.search.scroll = (page_shown * PAGE + 20) as f64 * f64::from(a.search_layout().row_h);
        frame(a);
        for r in requests(a) {
            if let SearchRequest::Rows { gen, from, to } = r {
                a.on_search_event(SearchEvent::Rows { gen, from, rows: page(from, to - from) }, t0());
            }
        }
    };
    let mut cut_next_to_the_choice = [false; 2];
    for distance in 26..36 {
        for down in [true, false] {
            let at = |step: u64| if down { step } else { pages - 1 - step };
            let chosen = if down { at(distance) * PAGE } else { (at(distance) + 1) * PAGE - 1 };
            let mut a = app();
            a.search_for("f");
            let gen = gen_of(&a);
            a.on_search_event(SearchEvent::Done { gen, total: pages * PAGE, version: 1 }, t0());
            for step in 0..70 {
                show(&mut a, at(step));
                if step == distance {
                    a.search.set_focus(Some(chosen));
                }
            }
            let left = (at(distance) * PAGE..(at(distance) + 1) * PAGE).filter(|r| a.search.rows.contains_key(r)).count() as u64;
            cut_next_to_the_choice[usize::from(down)] |= left > 0 && left < PAGE;
            assert_eq!(a.search_target().unwrap().0.display(), format!(r"C:\data\f{chosen}.txt"));
            show(&mut a, at(distance));
            let blank = (at(distance) * PAGE..(at(distance) + 1) * PAGE).filter(|&r| a.search.row(r).is_none()).count();
            assert_eq!(blank, 0, "rows next to {chosen} stay blank");
            assert!(a.search.picked(chosen) && a.search.anchor.is_none());
        }
    }
    assert_eq!(cut_next_to_the_choice, [true; 2], "the cut went through the page of the chosen result");
}

#[test]
fn the_chosen_result_folder_stays_visible_and_ends_with_the_search_or_its_scope() {
    let parent = |a: &mut App| {
        requests(a).into_iter().rev().find_map(|r| match r {
            SearchRequest::Query { paths, .. } => Some(paths.parent.map(|p| p.display().into_owned())),
            _ => None,
        })
    };
    let chosen = || {
        let mut a = app();
        a.open_search();
        a.toggle_search_folders();
        let gen = gen_of(&a);
        a.on_search_event(SearchEvent::Done { gen, total: 3, version: 0 }, t0());
        a.on_search_event(SearchEvent::Folders { gen, counts: vec![(br"C:\Work".to_vec(), 2), (br"C:\Old".to_vec(), 1)] }, t0());
        a.choose_result_folder(0, t0());
        a
    };
    let mut a = chosen();
    assert_eq!(parent(&mut a), Some(Some(r"C:\Work".into())));
    a.search_paste("photo");
    assert_eq!(parent(&mut a), Some(Some(r"C:\Work".into())), "other words keep the folder");
    let gen = gen_of(&a);
    a.on_search_event(SearchEvent::Done { gen, total: 0, version: 0 }, t0());
    a.on_search_event(SearchEvent::Folders { gen, counts: Vec::new() }, t0());
    assert_eq!(a.search.folders_summary, [(br"C:\Work".to_vec(), 0)]);
    requests(&mut a);
    a.choose_result_folder(0, t0());
    assert_eq!(parent(&mut a), Some(None));
    let mut a = chosen();
    a.close_search();
    a.open_search();
    assert_eq!(parent(&mut a), Some(None), "a search opened again covers every folder");
    let mut a = chosen();
    a.toggle_scope();
    assert_eq!(parent(&mut a), Some(None), "another scope");
    let mut a = chosen();
    a.open_folder_search();
    assert_eq!(parent(&mut a), Some(None), "another folder");
}
