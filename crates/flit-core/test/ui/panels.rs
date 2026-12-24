use super::*;
use crate::input::{CursorIcon, HitArea, Key, Mods, MouseButton};
use crate::listing::{attr, DirSnapshot, Listing, Meta};
use crate::path::FsPath;
use crate::provider::ProviderRequest;
use crate::sort::{self, CaseMode, SortKeys};
use crate::text::tests::Mono;
use crate::ui::harness::frame;
use crate::ui::TAB_W;
use crate::ui::{drop_effect, MenuItem, Persisted, WindowSession};
use std::sync::Arc;
use std::time::Duration;

const NO: Mods = Mods { ctrl: false, shift: false, alt: false };
const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };
const SHIFT: Mods = Mods { ctrl: false, shift: true, alt: false };
const CTRL_SHIFT: Mods = Mods { ctrl: true, shift: true, alt: false };

#[test]
fn system_window_buttons_leave_tabs_and_panel_controls_accessible_on_both_sides() {
    use crate::input::{WindowButton as B, WindowButtons};
    for scale in [0.9, 1.0, 1.25, 1.5] {
        for width in [520, 1200] {
            for sidebar in [true, false] {
                let mut app = app_at("/tmp");
                if !sidebar {
                    key(&mut app, Key::Char('B'), CTRL);
                }
                app.run_action("panel.open_right", t0());
                ev(&mut app, Event::ScaleChanged(scale));
                ev(&mut app, Event::Resized { width, height: 800 });
                ev(&mut app, Event::WindowButtons(WindowButtons { left: vec![B::Close, B::Minimize], right: vec![B::Maximize] }));
                frame(&mut app);
                let caps = app.tabs.panels.caption;
                assert_eq!(caps[2].x, 0.0);
                assert_eq!(caps[0].x, caps[2].right());
                assert_eq!(caps[1].right(), width as f32);
                assert!(app.tabs.panels.menu.x >= caps[0].right());
                assert!(app.tabs.panels.quick.x >= app.tabs.panels.menu.right());
                for id in app.order() {
                    let l = layout_of(&app, id);
                    for r in l.tabs.iter().map(|t| t.0).chain([l.actions, l.new_tab]).filter(|r| r.w > 0.0) {
                        assert!(r.w >= 0.0);
                        assert!(caps.iter().all(|c| r.right() <= c.x || r.x >= c.right()), "{r:?} overlaps {caps:?}");
                        assert!(r.right() <= l.title.right() + 0.5);
                    }
                }
                for (i, area) in [HitArea::Minimize, HitArea::Maximize, HitArea::Close].into_iter().enumerate() {
                    assert_eq!(app.hit_test(caps[i].x + caps[i].w / 2.0, caps[i].h / 2.0), area);
                }
            }
        }
    }
}

#[test]
fn system_window_buttons_are_runtime_only_and_hidden_controls_cannot_be_invoked() {
    use crate::input::{WindowButton as B, WindowButtons};
    let mut app = app_at("/tmp");
    let mut other = app_at("/tmp");
    let before = app.persisted();
    ev(&mut app, Event::WindowButtons(WindowButtons { left: vec![B::Close], right: vec![] }));
    frame(&mut app);
    assert_eq!(app.tabs.panels.caption[0].w, 0.0);
    assert_eq!(app.tabs.panels.caption[1].w, 0.0);
    assert!(app.tabs.panels.caption[2].w > 0.0);
    let tree = app.accessibility();
    assert!(!tree.nodes.iter().any(|n| n.name == S::A11yButtonMaximize.t() || n.name == S::A11yButtonMinimize.t()));
    assert_eq!(app.persisted(), before);
    frame(&mut other);
    assert_eq!(other.tabs.panels.caption[2].right(), 1200.0);
    assert!(other.tabs.panels.caption.iter().all(|r| r.w > 0.0));
    ev(&mut app, Event::WindowButtons(WindowButtons { left: vec![], right: vec![] }));
    assert!(app.tabs.panels.caption.iter().all(|r| r.w == 0.0));
    assert_eq!(app.tabs.panels.menu.x, app.s(4.0));
}

#[test]
fn all_left_split_empty_and_default_captions_keep_rendered_tab_strips_in_their_panels() {
    use crate::input::{WindowButton as B, WindowButtons};
    for buttons in [WindowButtons::default(), WindowButtons { left: vec![B::Close, B::Minimize, B::Maximize], right: vec![] }, WindowButtons { left: vec![B::Close], right: vec![B::Minimize] }, WindowButtons { left: vec![], right: vec![] }] {
        for scale in [0.9, 1.0, 1.25, 1.5] {
            let mut app = three(r"C:\a");
            ev(&mut app, Event::ScaleChanged(scale));
            ev(&mut app, Event::Resized { width: 520, height: 800 });
            ev(&mut app, Event::WindowButtons(buttons.clone()));
            let mut g = Gfx::new(Mono, 1024);
            app.frame(&mut g, t0());
            assert!(g.dl.instances.iter().all(|i| i.rect.iter().all(|f| f.is_finite()) && i.rect[2] >= 0.0 && i.rect[3] >= 0.0));
            assert!(!g.dl.instances.iter().any(|i| i.kind == crate::render::kind::GLYPH && i.rect[0] < 0.0 && i.rect[1] < 0.0), "hidden strip controls do not draw glyphs at the origin");
            let caps = app.tabs.panels.caption;
            for id in app.order() {
                app.activate_panel(id);
                app.frame(&mut g, t0());
                let l = &app.layout;
                let clip = app.strip_clip(false);
                assert!(clip.w >= 0.0 && clip.x >= l.title.x && clip.right() <= l.title.right() + 0.5);
                if l.title.y > 0.5 {
                    assert_eq!(clip.x, l.title.x);
                } else {
                    assert!(caps.iter().filter(|c| c.w > 0.0).all(|c| clip.w == 0.0 || clip.right() <= c.x || clip.x >= c.right()));
                }
                assert_eq!(app.tabs.panels.caption, caps, "changing active panel keeps window controls in place");
            }
        }
    }
}

#[test]
fn disabling_animations_during_a_split_immediately_finishes_the_panels_and_insertion_marker() {
    for system in [false, true] {
        let mut app = app_at(r"C:\a");
        app.set_animations_wanted(true);
        app.run_action("panel.open_right", t0());
        assert!(app.tabs.panels.growing.is_some());
        if system {
            ev(&mut app, Event::Animations(false));
            assert!(app.settings.animations_wanted);
        } else {
            app.set_animations_wanted(false);
            assert!(app.settings.system_animations);
        }
        app.layout();
        assert!(!app.animations);
        assert!(app.tabs.panels.growing.is_none() && app.tabs.panels.closing.is_none());
        let rects: Vec<_> = app.tabs.panels.list.iter().map(|p| p.rect).collect();
        assert!((rects[0].w - rects[1].w).abs() <= 1.0);
        let tab = app.layout.tabs[0].0;
        assert!(tab.w > 0.0);
        assert!(app.tab_incoming(Some((tab.right() - 2.0, tab.y + 100.0))));
        assert!(app.insert_mark().is_some());
    }
}

fn t0() -> Instant {
    Instant::now()
}

fn loc(s: &str) -> Location {
    Location::parse(s).unwrap()
}

fn app_at(path: &str) -> App {
    let mut app = App::new(Persisted { path: loc(path), ..Default::default() }, Vec::new(), 0, false, 1.0, (1200, 800), t0());
    app.animations = false;
    app.drain_effects().for_each(drop);
    app
}

fn publish(t: &Tab, items: &[(&str, bool)]) {
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for &(n, dir) in items {
        let i = listing.push(n.as_bytes(), Meta { attrs: if dir { attr::DIR } else { 0 }, ..Default::default() });
        keys.push(listing.name(i));
    }
    let mut order = Vec::new();
    sort::sort(&listing, &keys, t.view_spec, &mut order);
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order, view: t.view_spec, done: true, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
}

fn deliver(app: &mut App, items: &[(&str, bool)]) {
    publish(app.tab(), items);
    app.poll();
}

fn key(app: &mut App, key: Key, mods: Mods) {
    app.on_event(&Event::Key { key, mods, pressed: true }, t0());
    app.on_event(&Event::Key { key, mods: NO, pressed: false }, t0());
}

fn ev(app: &mut App, e: Event) {
    app.on_event(&e, t0());
}

fn listed(app: &mut App) -> Vec<(TabId, Location)> {
    app.drain_effects().filter_map(|e| if let Effect::Provider { req: ProviderRequest::List { tab, path, .. }, .. } = e { Some((tab, Location::Local(path))) } else { None }).collect()
}

fn tree(n: &Node) -> String {
    match n {
        Node::Leaf(id) => id.to_string(),
        Node::Group { down, kids } => format!("({})", kids.iter().map(|(k, _)| tree(k)).collect::<Vec<_>>().join(if *down { "/" } else { "|" })),
    }
}

fn shape(app: &App) -> String {
    tree(&app.tabs.panels.root)
}

fn rect(app: &App, id: u32) -> Rect {
    app.tabs.panels.list.iter().find(|p| p.id == id).unwrap().rect
}

fn layout_of(app: &App, id: u32) -> &Layout {
    if id == app.tabs.panels.here {
        &app.layout
    } else {
        &app.tabs.panels.list.iter().find(|p| p.id == id).unwrap().layout
    }
}

fn row_in(l: &Layout, row: usize) -> (f32, f32) {
    (l.cols[0].x + 60.0, l.list.y + (row as f32 + 0.5) * l.row_h)
}

fn three(path: &str) -> App {
    let mut app = app_at(path);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    key(&mut app, Key::Char('S'), CTRL);
    app.drain_effects().for_each(drop);
    app
}

fn labels(items: &[MenuItem]) -> Vec<String> {
    items
        .iter()
        .flat_map(|i| match i {
            MenuItem::Command { label, .. } => vec![label.clone()],
            MenuItem::Submenu { items, .. } => labels(items),
            MenuItem::Header(_) | MenuItem::Separator => Vec::new(),
        })
        .collect()
}

fn menu(app: &mut App) -> Vec<String> {
    let m = app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m.menu) } else { None }).expect("menu shown");
    labels(&m)
}

#[test]
fn split_right_and_bottom_build_a_tree_and_move_the_focus_to_the_new_panel() {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("sub", true)]);
    let first = app.tab().id;
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    assert_eq!(shape(&app), "(0|1)");
    assert_eq!(app.tabs.panels.active, 1);
    assert_ne!(app.tab().id, first);
    assert_eq!(app.tab().location(), &loc(r"C:\a"), "the new panel opens the current folder");
    assert_eq!(app.parked_tabs().map(|t| (t.id, t.rows())).collect::<Vec<_>>(), [(first, 1)], "the first panel keeps its listing");
    assert_eq!(listed(&mut app), [(app.tab().id, loc(r"C:\a"))]);
    assert!(rect(&app, 1).x > rect(&app, 0).right(), "the new panel is on the right");
    key(&mut app, Key::Char('S'), CTRL);
    assert_eq!(shape(&app), "(0|(1/2))");
    assert!(rect(&app, 2).y > rect(&app, 1).bottom() - 1.0 && rect(&app, 2).x == rect(&app, 1).x);
    key(&mut app, Key::Char('S'), CTRL);
    assert_eq!(shape(&app), "(0|(1/2/3))", "a split along the group adds a sibling right after the panel");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    assert_eq!(shape(&app), "(0|(1/2/(3|4)))");
    app.activate_panel(0);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    assert_eq!(shape(&app), "(0|5|(1/2/(3|4)))");
    assert_eq!(app.panel_count(), 6);
}

#[test]
fn every_panel_has_its_own_tab_row_and_only_the_active_one_a_status_bar() {
    let mut app = three(r"C:\a");
    frame(&mut app);
    let (a, b, c) = (layout_of(&app, 0).clone(), layout_of(&app, 1).clone(), layout_of(&app, 2).clone());
    assert_eq!((a.title.y, b.title.y), (0.0, 0.0), "the top panels' tab rows are the title row");
    assert_eq!(c.title.y, rect(&app, 2).y);
    assert!(a.tabs[0].0.w > 0.0 && b.tabs[0].0.w > 0.0 && c.tabs[0].0.w > 0.0);
    assert_eq!(a.tabs[0].0.w, app.s(TAB_W), "tabs have one fixed width");
    let cap = app.tabs.panels.caption;
    assert!(cap[0].x >= b.actions.right() && cap[2].right() == 1200.0 && b.title.contains(cap[1].x + 1.0, 5.0), "the captions end the top right panel's row");
    assert!(a.actions.right() <= rect(&app, 0).right());
    assert_eq!(app.tabs.panels.active, 2);
    assert!(app.layout.status.h > 0.0 && a.status.h == 0.0 && b.status.h == 0.0);
    assert_eq!(app.layout.status.bottom(), 800.0);
    let side = app.nav.sidebar.rect;
    assert_eq!((side.y, side.bottom()), (app.s(TAB_H), 800.0), "Quick Access runs from below the title row to the bottom");
    assert!(app.tabs.panels.menu.right() <= side.right() && app.tabs.panels.quick.right() <= side.right(), "the menu and the toggle sit above Quick Access");
    assert_eq!(rect(&app, 0).x, side.right());
    assert_eq!(app.hit_test(b.new_tab.right() + 30.0, 10.0), HitArea::Caption);
    assert_eq!(app.hit_test(a.new_tab.right() + 30.0, 10.0), HitArea::Caption);
    assert_eq!(app.hit_test(a.tabs[0].0.x + 20.0, 10.0), HitArea::Client, "a tab of an inactive top panel is not a drag area");
    assert_eq!(app.hit_test((app.tabs.panels.menu.right() + app.tabs.panels.quick.x) / 2.0, 10.0), HitArea::Caption, "so is the space between the menu and the toggle");
    assert_eq!(app.hit_test(app.tabs.panels.menu.x + 5.0, 10.0), HitArea::Client);
    assert_eq!(app.hit_test(c.new_tab.right() + 30.0, c.title.y + 10.0), HitArea::Client, "a lower panel's tab row is not a drag area");
    assert_eq!(app.hit_test(cap[2].x + 5.0, 5.0), HitArea::Close);
    key(&mut app, Key::Char('B'), CTRL);
    assert_eq!(app.nav.sidebar.rect.w, 0.0);
    assert_eq!(rect(&app, 0).x, 0.0);
    assert!(layout_of(&app, 0).tabs[0].0.x > app.tabs.panels.quick.right(), "tabs start after the menu and the toggle");
}

#[test]
fn the_status_bar_slides_out_of_the_old_panel_and_into_the_new_one() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    app.animations = true;
    let t = t0();
    app.frame(&mut Gfx::new(Mono, 1024), t);
    let full = app.s(24.0);
    assert_eq!((layout_of(&app, 0).status.h, layout_of(&app, 1).status.h), (0.0, full));
    app.activate_panel(0);
    app.frame(&mut Gfx::new(Mono, 1024), t + Duration::from_millis(60));
    let (a, b) = (layout_of(&app, 0).status, layout_of(&app, 1).status);
    assert!(a.h > 0.0 && a.h < full, "the new panel's bar is on its way in: {}", a.h);
    assert!(b.h > 0.0 && b.h < full, "the old panel's bar is on its way out: {}", b.h);
    assert_eq!(layout_of(&app, 0).bottom, a.y, "the list ends where the bar begins");
    app.frame(&mut Gfx::new(Mono, 1024), t + Duration::from_millis(400));
    assert_eq!((layout_of(&app, 0).status.h, layout_of(&app, 1).status.h), (full, 0.0));
    app.animations = false;
    app.activate_panel(1);
    app.frame(&mut Gfx::new(Mono, 1024), t + Duration::from_millis(410));
    assert_eq!((layout_of(&app, 0).status.h, layout_of(&app, 1).status.h), (0.0, full), "without Animations it switches at once");
}

#[test]
fn checkboxes_of_one_panel_do_not_replay_their_animation_while_another_panel_has_a_selection() {
    let mut app = app_at(r"C:\a");
    let items = [("a.txt", false), ("b.txt", false), ("c.txt", false)];
    deliver(&mut app, &items);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    deliver(&mut app, &items);
    app.tab_mut().view.as_mut().unwrap().set_selected(1, true);
    app.activate_panel(0);
    app.tab_mut().view.as_mut().unwrap().set_selected(0, true);
    app.animations = true;
    let t = t0();
    for ms in [0, 100, 300, 500, 700] {
        app.frame(&mut Gfx::new(Mono, 1024), t + Duration::from_millis(ms));
    }
    let now = t + Duration::from_millis(700);
    assert_eq!(app.details.checks.progress(0, now), 1.0, "the active panel's box stays drawn");
    let other = app.visit(1, |a| a.details.checks.progress(1, now));
    assert_eq!(other, 1.0, "the other panel's box stays drawn too");
}

#[test]
fn clicks_tab_and_directions_select_panels() {
    let mut app = three(r"C:\a");
    frame(&mut app);
    key(&mut app, Key::Tab, NO);
    assert_eq!(app.tabs.panels.active, 0, "Tab wraps around the panels");
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Title(_))));
    key(&mut app, Key::Tab, SHIFT);
    assert_eq!(app.tabs.panels.active, 2);
    key(&mut app, Key::Tab, SHIFT);
    assert_eq!(app.tabs.panels.active, 1);
    app.run_action("panel.below", t0());
    assert_eq!(app.tabs.panels.active, 2);
    app.run_action("panel.left", t0());
    assert_eq!(app.tabs.panels.active, 0);
    app.run_action("panel.left", t0());
    assert_eq!(app.tabs.panels.active, 0, "nothing on the left");
    app.run_action("panel.right", t0());
    assert_eq!(app.tabs.panels.active, 1, "the closest panel on the right overlapping most");
    app.run_action("panel.above", t0());
    assert_eq!(app.tabs.panels.active, 1);
    let r = rect(&app, 2);
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    ev(&mut app, Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
    ev(&mut app, Event::MouseUp { x, y, button: MouseButton::Left });
    assert_eq!(app.tabs.panels.active, 2);
    app.focus = Focus::Nav;
    key(&mut app, Key::Tab, NO);
    assert_eq!(app.tabs.panels.active, 2, "Tab outside the list keeps moving the keyboard focus");
    assert_ne!(app.focus, Focus::Nav);
}

#[test]
fn a_click_in_an_inactive_panel_activates_it_and_lands_on_its_row() {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("sub", true), ("a.txt", false), ("b.txt", false)]);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    deliver(&mut app, &[("sub", true), ("a.txt", false), ("b.txt", false)]);
    frame(&mut app);
    let (left, right) = (app.parked_tabs().next().unwrap().id, app.tab().id);
    let (x, y) = row_in(layout_of(&app, 0), 2);
    ev(&mut app, Event::MouseMove { x, y });
    ev(&mut app, Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
    ev(&mut app, Event::MouseUp { x, y, button: MouseButton::Left });
    assert_eq!(app.tab().id, left);
    assert_eq!(app.parked_tabs().next().unwrap().id, right);
    let v = app.tab().view.as_ref().unwrap();
    assert_eq!(v.selected().map(|i| v.listing().name(i).to_vec()).collect::<Vec<_>>(), [b"b.txt".to_vec()]);
    let tab = layout_of(&app, 1).tabs[0].0;
    ev(&mut app, Event::MouseMove { x: tab.x + 20.0, y: tab.y + 10.0 });
    assert_eq!(app.tabs.panels.hover, Some((1, Hit::Tab(0))), "tabs of an inactive panel react to the pointer");
}

#[test]
fn folders_open_in_new_panels_from_the_keyboard_and_menus() {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("sub", true), ("a.txt", false)]);
    key(&mut app, Key::Down, NO);
    key(&mut app, Key::Enter, CTRL_SHIFT);
    assert_eq!(app.tab().location(), &loc(r"C:\a\sub"));
    assert_eq!(shape(&app), "(0|1)");
    app.activate_panel(0);
    app.context_menu();
    let m = menu(&mut app);
    assert!(m.contains(&"Open In Right Split".into()) && m.contains(&"Open In Bottom Split".into()), "{m:?}");
    app.run_action("panel.open_bottom", t0());
    assert_eq!(shape(&app), "((0/2)|1)");
    assert_eq!(app.tab().location(), &loc(r"C:\a\sub"));
    app.panel_quick_menu();
    let m = menu(&mut app);
    assert!(m.contains(&"Split Right".into()) && m.contains(&"Split Bottom".into()), "{m:?}");
    let hide = &crate::ui::SETTINGS[crate::ui::settings::index("general.menu_panes").unwrap()];
    assert!(hide.set(&mut app, crate::ui::Value::Bool(false)));
    key(&mut app, Key::Escape, NO);
    app.context_menu();
    let m = menu(&mut app);
    assert!(!m.contains(&"Split Right".into()), "the setting hides the panel commands: {m:?}");
}

#[test]
fn closing_the_last_tab_closes_the_panel_and_the_last_panel_closes_the_window() {
    let mut app = three(r"C:\a");
    let gone = app.tab().id;
    key(&mut app, Key::Char('T'), CTRL);
    assert_eq!(app.tabs().len(), 2);
    key(&mut app, Key::Char('W'), CTRL);
    assert_eq!(shape(&app), "(0|(1/2))", "a panel with tabs left stays");
    key(&mut app, Key::Char('W'), CTRL);
    assert_eq!(shape(&app), "(0|1)", "the group of one collapses");
    assert_eq!(app.tabs.panels.active, 1);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: ProviderRequest::Watch { tab, path: None, .. }, .. } if tab == gone)));
    key(&mut app, Key::Char('S'), CTRL);
    key(&mut app, Key::Char('T'), CTRL);
    key(&mut app, Key::Char('W'), CTRL_SHIFT);
    assert_eq!(shape(&app), "(0|1)", "Close All Tabs closes the panel with all its tabs");
    assert!(app.tabs.closed.len() >= 2);
    app.activate_panel(0);
    key(&mut app, Key::Char('W'), CTRL);
    assert_eq!(shape(&app), "1");
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Window(WindowCmd::Close))));
    key(&mut app, Key::Char('W'), CTRL);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Window(WindowCmd::Close))));
}

#[test]
fn closing_tabs_excludes_them_from_the_next_session() {
    for action in ["tab.close", "tab.close_all"] {
        let mut app = app_at(r"C:\a");
        if action == "tab.close_all" {
            key(&mut app, Key::Char('T'), CTRL);
            assert_eq!(app.tabs().len(), 2);
        }
        assert!(app.run_action(action, t0()));
        assert!(app.drain_effects().any(|e| matches!(e, Effect::Window(WindowCmd::Close))));
        assert_eq!(app.session(), WindowSession::default());
        let restarted = App::new(app.persisted(), Vec::new(), 0, false, 1.0, (1200, 800), t0());
        assert_eq!(restarted.session().tabs, [Location::home_page()]);
    }

    let mut app = app_at(r"C:\a");
    app.close_window(t0());
    assert_eq!(app.session().tabs, [loc(r"C:\a")]);
    assert_eq!(app.persisted().path, loc(r"C:\a"));
}

#[test]
fn separators_drag_with_a_minimum_and_a_double_click_centres_them() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    frame(&mut app);
    let bar = app.tabs.panels.seps[0].rect;
    let (x, y) = (bar.x, 400.0);
    ev(&mut app, Event::MouseMove { x, y });
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Cursor(CursorIcon::ResizeHorizontal))));
    let rev = app.session_rev();
    ev(&mut app, Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
    ev(&mut app, Event::MouseMove { x: x - 100.0, y });
    assert!((rect(&app, 0).w - (bar.x - rect(&app, 0).x - 100.0)).abs() <= 1.0);
    ev(&mut app, Event::MouseMove { x: 0.0, y });
    assert_eq!(rect(&app, 0).w, app.s(75.0), "a panel keeps its minimum size");
    ev(&mut app, Event::MouseUp { x: 0.0, y, button: MouseButton::Left });
    assert!(app.session_rev() > rev);
    let bar = app.tabs.panels.seps[0].rect;
    ev(&mut app, Event::MouseDown { x: bar.x, y, button: MouseButton::Left, clicks: 2 });
    ev(&mut app, Event::MouseUp { x: bar.x, y, button: MouseButton::Left });
    assert!((rect(&app, 0).w - rect(&app, 1).w).abs() <= 1.0, "{} vs {}", rect(&app, 0).w, rect(&app, 1).w);
}

#[test]
fn even_siblings_and_even_all_reset_the_sizes() {
    let mut app = three(r"C:\a");
    app.set_sep(1, 100.0);
    app.set_sep(0, 300.0);
    assert!((rect(&app, 1).h - 100.0).abs() <= 1.0 && (rect(&app, 0).w - 300.0).abs() <= 1.0);
    app.run_action("panel.even_siblings", t0());
    assert!((rect(&app, 1).h - rect(&app, 2).h).abs() <= 1.0);
    assert!((rect(&app, 0).w - 300.0).abs() <= 1.0, "only the group of the active panel");
    app.set_sep(1, 100.0);
    app.run_action("panel.even_all", t0());
    assert!((rect(&app, 1).h - rect(&app, 2).h).abs() <= 1.0 && (rect(&app, 0).w - rect(&app, 1).w).abs() <= 1.0);
}

#[test]
fn shift_wheel_moves_the_separator_of_the_innermost_group_of_the_panel() {
    let mut app = three(r"C:\a");
    frame(&mut app);
    let sizes = |a: &App| (rect(a, 0).w, rect(a, 1).h);
    let wheel = |a: &mut App, id: u32, dy: f32| {
        let r = rect(a, id);
        ev(a, Event::MouseMove { x: r.x + r.w / 2.0, y: r.y + r.h / 2.0 });
        a.mods = SHIFT;
        ev(a, Event::Wheel { dx: 0.0, dy });
        a.mods = NO;
    };
    let before = sizes(&app);
    wheel(&mut app, 0, -1.0);
    assert!(sizes(&app).0 > before.0 && sizes(&app).1 == before.1, "over A the A|B separator moves");
    let before = sizes(&app);
    wheel(&mut app, 1, -1.0);
    assert!(sizes(&app).1 > before.1 && sizes(&app).0 == before.0, "over B the B/C separator moves");
    let before = sizes(&app);
    wheel(&mut app, 2, 1.0);
    assert!(sizes(&app).1 < before.1 && sizes(&app).0 == before.0, "over C too");
    assert_eq!(app.tabs.panels.active, 2, "the wheel does not change the active panel");
}

#[test]
fn listings_and_events_reach_tabs_of_inactive_panels() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    key(&mut app, Key::Char('S'), CTRL);
    deliver(&mut app, &[("x", false)]);
    let parked: Vec<TabId> = app.parked_tabs().map(|t| t.id).collect();
    assert_eq!(parked.len(), 2);
    for t in app.parked_tabs() {
        publish(t, &[("one", false), ("two", false)]);
    }
    app.poll();
    assert!(app.parked_tabs().all(|t| t.rows() == 2) && app.tab().rows() == 1);
    let (id, gen) = app.parked_tabs().map(|t| (t.id, t.gen)).next().unwrap();
    app.drain_effects().for_each(drop);
    app.on_provider_event(ProviderEvent::Rescan { tab: id, gen }, t0());
    assert_eq!(listed(&mut app), [(id, loc(r"C:\a"))]);
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Title(_))));
    let t = app.parked_tabs().find(|t| t.id == id).unwrap();
    publish(t, &[("one", false), ("two", false), ("three", false)]);
    app.poll();
    assert_eq!(app.parked_tabs().find(|t| t.id == id).unwrap().rows(), 3);
    let mut g = Gfx::new(Mono, 2048);
    app.frame(&mut g, t0());
    let gens: Vec<u64> = app.parked_tabs().map(|t| t.gen).collect();
    assert_eq!(app.parked_rows().map(|r| r.0).collect::<Vec<_>>(), gens);
    let all = g.dl.instances.len();
    app.run_action("tab.close_all", t0());
    app.run_action("tab.close_all", t0());
    app.frame(&mut g, t0());
    assert!(g.dl.instances.len() < all, "inactive panels are drawn");
    assert_eq!(app.parked_rows().count(), 0);
}

#[test]
fn the_wheel_scrolls_an_inactive_panel_without_activating_it() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    let names: Vec<String> = (0..300).map(|i| format!("f{i}.txt")).collect();
    let items: Vec<(&str, bool)> = names.iter().map(|n| (n.as_str(), false)).collect();
    deliver(&mut app, &items);
    publish(app.parked_tabs().next().unwrap(), &items);
    app.poll();
    frame(&mut app);
    let (x, y) = row_in(layout_of(&app, 0), 3);
    ev(&mut app, Event::MouseMove { x, y });
    ev(&mut app, Event::Wheel { dx: 0.0, dy: -3.0 });
    assert_eq!(app.tabs.panels.active, 1);
    assert!(app.parked_tabs().next().unwrap().scroll_target > 0.0);
    assert_eq!(app.tab().scroll_target, 0.0);
}

#[test]
fn dragging_files_over_an_inactive_panel_activates_it_for_the_drop() {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("a.txt", false)]);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    deliver(&mut app, &[("a.txt", false)]);
    frame(&mut app);
    let (x, y) = row_in(layout_of(&app, 0), 0);
    let paths = vec![FsPath::parse(r"D:\in\f.txt").unwrap()];
    let effect = app.drag(&DragEvent::Enter { paths, x, y, mods: NO, allowed: drop_effect::COPY | drop_effect::MOVE, right: false }, t0());
    assert_eq!(app.tabs.panels.active, 0);
    assert_ne!(effect, drop_effect::NONE);
}

#[test]
fn startup_folder_reuses_the_tab_in_its_restored_panel() {
    let paths: Vec<_> = ["/etc", "/var/log", "/usr/bin"].iter().map(|s| Location::parse(s).unwrap()).collect();
    let mut app = app_at("/usr/bin");
    app.restore_tabs(&paths, 2);
    app.restore_panels(&PanelsSession { root: Shape::Group { down: false, kids: vec![(Shape::Leaf { tabs: 2, cur: 1 }, 0.5), (Shape::Leaf { tabs: 1, cur: 0 }, 0.5)] }, active: 1 });
    assert!(app.focus_folder(&paths[0]));
    assert_eq!(app.current_location(), &paths[0]);
    assert!(!app.focus_folder(&Location::parse("/tmp").unwrap()));
    let saved = app.session();
    assert_eq!((saved.tabs, saved.cur, saved.panels.unwrap().active), (paths, 0, 0));
}

#[test]
fn sessions_keep_the_panel_tree_and_old_sessions_load_into_one_panel() {
    let mut app = three(r"C:\a");
    key(&mut app, Key::Char('T'), CTRL);
    app.activate_panel(1);
    app.set_sep(0, 400.0);
    let s = app.session();
    assert_eq!(s.tabs.len(), 4);
    assert_eq!(s.cur, 1);
    let p = s.panels.clone().unwrap();
    assert_eq!(p.active, 1);
    let Shape::Group { down: false, kids } = &p.root else { panic!("{:?}", p.root) };
    assert!(matches!(&kids[1].0, Shape::Group { down: true, kids } if kids[1].0 == Shape::Leaf { tabs: 2, cur: 1 }));
    let mut back = app_at(r"C:\a");
    back.restore_tabs(&s.tabs, s.cur);
    back.restore_trails(&s.trails);
    back.drain_effects().for_each(drop);
    back.restore_panels(&p);
    assert_eq!(shape(&back), "(1|(2/3))");
    assert_eq!(back.session(), s);
    assert_eq!(listed(&mut back).len(), 2, "the shown tabs of the other panels load at once");
    assert!((rect(&back, 1).w - 400.0).abs() <= 1.0);
    let mut old = app_at(r"C:\a");
    old.restore_tabs(&s.tabs, s.cur);
    assert_eq!((old.panel_count(), old.tabs().len()), (1, 4), "a session without panels puts every tab into one panel");
    assert_eq!(old.session(), WindowSession { panels: None, ..s.clone() });
    old.restore_panels(&PanelsSession { root: Shape::Leaf { tabs: 4, cur: 0 }, active: 0 });
    assert_eq!(old.panel_count(), 1);
    old.restore_panels(&PanelsSession { root: Shape::Group { down: false, kids: vec![(Shape::Leaf { tabs: 1, cur: 0 }, 1.0), (Shape::Leaf { tabs: 1, cur: 0 }, 1.0)] }, active: 0 });
    assert_eq!(old.panel_count(), 1, "a tree that does not match the tabs is ignored");
}

#[test]
fn the_wheel_over_a_blank_spot_of_an_inactive_panel_does_not_recurse() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    let strip = layout_of(&app, 0).title;
    let (x, y) = (strip.right() - 40.0, strip.y + strip.h / 2.0);
    app.tabs.panels.active = 1;
    ev(&mut app, Event::MouseMove { x, y });
    assert_eq!(app.visit(0, |a| a.hit(x, y)), Hit::None, "a blank spot of the tab row");
    ev(&mut app, Event::Wheel { dx: 0.0, dy: -1.0 });
    assert_eq!(app.tabs.panels.active, 1);
}

fn click(app: &mut App, r: Rect) {
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    ev(app, Event::MouseMove { x, y });
    ev(app, Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 });
    ev(app, Event::MouseUp { x, y, button: MouseButton::Left });
}

#[test]
fn breadcrumb_scroll_and_header_glow_belong_to_their_own_panel() {
    let deep = r"C:\one\two\three\four\five\six\seven\eight\nine\ten";
    let mut app = app_at(deep);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    app.navigate(loc(&format!(r"{deep}\eleven")), t0());
    deliver(&mut app, &[("f.txt", false)]);
    let mut g = Gfx::new(Mono, 1024);
    let t = Instant::now() + Duration::from_secs(1);
    app.frame(&mut g, t);
    let left = app.layout.crumb_arrows[0];
    assert!(left.w > 0.0, "the path overflows a half-width address bar");
    click(&mut app, left);
    app.frame(&mut g, t);
    assert!(app.addr.shift > 0.0, "the other panel's folder does not reset the scroll");

    app.animations = true;
    let h = app.layout.header;
    let col = app.layout.cols[1];
    ev(&mut app, Event::MouseMove { x: col.x + 6.0, y: h.y + h.h / 2.0 });
    assert!(app.head_hot.is_some());
    app.frame(&mut g, t + Duration::from_millis(500));
    assert!(!app.frame(&mut g, t + Duration::from_secs(2)), "the header glow settles instead of restarting every frame");
    assert_eq!(app.head_glow.alpha((app.tabs.panels.here, 1, false), t + Duration::from_secs(2)), 1.0);
}

#[test]
fn a_tab_drag_ends_on_focus_loss_and_ignores_other_buttons_and_shortcuts() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    app.open_new_tab(t0());
    app.layout();
    assert_eq!(app.tabs.items.len(), 2);
    let left = rect(&app, 0);
    let (x, y) = (left.x + 100.0, left.y + left.h / 2.0);
    start_tab_drag(&mut app, x, y);
    assert!(app.tabs.docking.is_some());
    key(&mut app, Key::Char('W'), CTRL);
    assert_eq!(app.tabs.items.len(), 2, "shortcuts wait for the drag to end");
    ev(&mut app, Event::MouseDown { x, y, button: MouseButton::Right, clicks: 1 });
    ev(&mut app, Event::MouseUp { x, y, button: MouseButton::Right });
    assert_eq!((app.tabs.panels.active, app.tabs.items.len()), (1, 2), "another button neither activates the panel below nor drops");
    assert!(app.tabs.docking.is_some());
    ev(&mut app, Event::Focus(false));
    assert!(app.tabs.docking.is_none() && app.drag == Drag::None);
    ev(&mut app, Event::MouseUp { x, y, button: MouseButton::Left });
    assert_eq!((shape(&app).as_str(), app.tabs.items.len()), ("(0|1)", 2));
}

#[test]
fn a_session_with_more_tabs_than_one_open_request_keeps_them_all_and_its_panels() {
    let mut app = app_at(r"C:\a");
    for _ in 0..20 {
        app.open_new_tab(t0());
    }
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    for _ in 0..20 {
        app.open_new_tab(t0());
    }
    let s = app.session();
    assert_eq!(s.tabs.len(), 42);
    let mut back = app_at(r"C:\a");
    back.animations = true;
    back.restore_tabs(&s.tabs, s.cur);
    back.restore_trails(&s.trails);
    back.restore_panels(s.panels.as_ref().unwrap());
    assert_eq!(back.panel_count(), 2);
    assert_eq!(back.session(), s);
    let t = Instant::now();
    back.frame(&mut Gfx::new(Mono, 1024), t);
    let ids: Vec<TabId> = back.tabs.items.iter().chain(back.tabs.panels.list.iter().flat_map(|p| &p.tabs)).map(|t| t.id).collect();
    assert!(ids.iter().all(|&id| back.tabs.strip.arrival(id, t) == 1.0), "restored panels do not slide their tabs in");
}

#[test]
fn a_tab_from_another_window_lands_in_the_panel_it_is_dropped_on() {
    let mut src = app_at(r"C:\x");
    src.open_new_tab(t0());
    src.move_tab_to_window();
    let moved = src.drain_effects().find_map(|e| if let Effect::MoveTab { tab, .. } = e { Some(tab) } else { None }).unwrap();
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    let strip = layout_of(&app, 0).title;
    app.insert_tab(moved, Some((strip.x + 40.0, strip.y + strip.h / 2.0)), t0());
    assert_eq!((app.tabs.panels.active, app.tabs.items.len()), (0, 2));
}

fn start_tab_drag(app: &mut App, x: f32, y: f32) {
    let r = app.layout.tabs[app.tabs.cur].0;
    ev(app, Event::MouseDown { x: r.x + 30.0, y: r.y + r.h / 2.0, button: MouseButton::Left, clicks: 1 });
    ev(app, Event::MouseMove { x, y });
}

fn offered(app: &App) -> Vec<Dock> {
    app.tabs.docking.as_ref().map_or(Vec::new(), |d| d.zones.iter().map(|z| z.dock).collect())
}

#[test]
fn a_tab_dropped_on_a_junction_becomes_a_column_along_the_whole_separator() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    app.activate_panel(0);
    key(&mut app, Key::Char('S'), CTRL);
    assert_eq!(shape(&app), "((0/2)|1)");
    let (low, right) = (rect(&app, 2), rect(&app, 1));
    start_tab_drag(&mut app, low.right() - 5.0, low.y + low.h / 2.0);
    let z = app.tabs.docking.as_ref().unwrap().zones.iter().find(|z| matches!(z.dock, Dock::Between { .. })).copied().expect("junction zone");
    assert_eq!((z.area.y, z.area.bottom()), (0.0, right.bottom()), "the column spans the separator, not just the lower half beside the cursor");
    assert!(z.area.x < low.right() && z.area.right() > right.x);
    let (x, y) = (z.button.x + 2.0, z.button.y + 2.0);
    ev(&mut app, Event::MouseMove { x, y });
    assert!(app.tabs.docking.as_ref().unwrap().hot.is_some());
    ev(&mut app, Event::MouseUp { x, y, button: MouseButton::Left });
    assert_eq!(shape(&app), "(0|3|1)", "the lower panel had one tab: it becomes the middle column");
}

#[test]
fn drops_that_would_leave_the_layout_as_it_is_are_not_offered() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    assert_eq!(shape(&app), "(0|1)");
    let (left, me) = (rect(&app, 0), rect(&app, 1));
    let mid = me.y + me.h / 2.0;
    start_tab_drag(&mut app, me.x + 5.0, mid);
    assert!(!offered(&app).iter().any(|d| matches!(d, Dock::Between { .. })), "a column between the panel and its neighbour is the same layout: {:?}", offered(&app));
    ev(&mut app, Event::MouseMove { x: me.x + me.w / 2.0, y: mid });
    assert_eq!(offered(&app), [], "a panel with one tab cannot be split by it");
    ev(&mut app, Event::MouseMove { x: me.right() - 5.0, y: mid });
    assert!(!offered(&app).contains(&Dock::Window { before: false }), "it already is the last column");
    ev(&mut app, Event::MouseMove { x: left.x + 5.0, y: mid });
    assert!(offered(&app).contains(&Dock::Window { before: true }) && offered(&app).contains(&Dock::Into(0)));
    ev(&mut app, Event::MouseMove { x: left.right() + 0.5, y: mid });
    assert!(offered(&app).contains(&Dock::Into(0)), "the gap between two panels is not a dead spot: {:?}", offered(&app));
    ev(&mut app, Event::MouseMove { x: me.x + me.w / 2.0, y: mid });
    ev(&mut app, Event::Key { key: Key::Other, mods: CTRL, pressed: true });
    assert!(offered(&app).contains(&Dock::Into(1)), "a copy may land in its own panel");
    ev(&mut app, Event::Key { key: Key::Escape, mods: NO, pressed: true });
    assert_eq!(shape(&app), "(0|1)");
}

#[test]
fn only_the_dragged_tab_lights_up_while_it_docks() {
    let mut app = three(r"C:\a");
    assert_eq!(shape(&app), "(0|(1/2))");
    let accent = app.look.palette.base.accent.0;
    let lit = |g: &Gfx<Mono>, r: Rect| g.dl.instances.iter().any(|i| i.color == accent && r.contains(i.rect[0] + 1.0, i.rect[1] + 1.0));
    let mut g = Gfx::new(Mono, 1024);
    let far = rect(&app, 0);
    start_tab_drag(&mut app, far.x + 100.0, far.y + far.h / 2.0);
    assert!(app.tabs.docking.is_some());
    app.frame(&mut g, t0());
    for id in [0, 1] {
        assert!(!lit(&g, layout_of(&app, id).tabs[0].0), "panel {id} is not the source");
    }
    assert!(lit(&g, app.layout.tabs[app.tabs.cur].0), "the source tab is lit");
}

#[test]
fn a_tab_moved_out_of_a_panel_with_one_tab_closes_the_panel() {
    let mut app = app_at(r"C:\a");
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    app.move_tab_to_window();
    assert!(app.drain_effects().any(|e| matches!(e, Effect::MoveTab { last: false, .. })));
    assert_eq!(app.panel_count(), 1);
    app.move_tab_to_window();
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::MoveTab { .. })), "the only tab of the window stays");
}

#[test]
fn a_split_opens_the_new_panel_with_a_short_slide_and_then_rests() {
    let mut app = app_at(r"C:\a");
    app.animations = true;
    deliver(&mut app, &[("sub", true)]);
    let mut g = Gfx::new(crate::text::tests::Mono, 1024);
    let t = Instant::now();
    app.frame(&mut g, t);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    assert!(app.frame(&mut g, Instant::now()), "the panes move apart over a few frames");
    let early = rect(&app, 1).w;
    let later = Instant::now() + std::time::Duration::from_millis(400);
    app.frame(&mut g, later);
    assert!(!app.frame(&mut g, later + std::time::Duration::from_millis(200)), "the loading note that arrived meanwhile has slid in too");
    let settled = rect(&app, 1).w;
    assert!(early < settled && (rect(&app, 0).w - settled).abs() <= 2.0, "{early} {settled}");
}

#[test]
fn closing_a_split_panel_slides_it_shut_and_the_neighbour_takes_the_room() {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("sub", true)]);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    let mut g = Gfx::new(crate::text::tests::Mono, 1024);
    app.frame(&mut g, Instant::now());
    let half = rect(&app, 0).w;
    app.animations = true;
    app.close_panel();
    let t = app.tabs.panels.closing.as_ref().unwrap().2;
    app.frame(&mut g, t);
    let start = rect(&app, 0).w;
    app.frame(&mut g, t + Duration::from_millis(50));
    let mid = rect(&app, 0).w;
    app.frame(&mut g, t + Duration::from_millis(400));
    let end = rect(&app, 0).w;
    assert!(start <= half + 1.0 && start < mid && mid < end, "{half} {start} {mid} {end}");
    assert!(app.tabs.panels.closing.is_none());
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    app.animations = false;
    app.close_panel();
    app.frame(&mut g, t + Duration::from_millis(500));
    assert_eq!(rect(&app, 0).w, end, "without Animations it closes at once");
}

#[test]
fn every_panel_draws_inside_its_own_rect_even_mid_split_with_wide_columns() {
    let mut app = app_at(r"C:\a");
    app.animations = true;
    deliver(&mut app, &[("sub", true), ("file.txt", false)]);
    let mut g = Gfx::new(Mono, 1024);
    let t = Instant::now();
    app.frame(&mut g, t);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    for ms in [16u64, 60, 400] {
        app.frame(&mut g, t + Duration::from_millis(ms));
        let rects: Vec<Rect> = [0, 1].map(|id| rect(&app, id)).to_vec();
        let content_top = app.s(TAB_H);
        let inside = |i: &crate::render::Instance| rects.iter().any(|r| i.clip[0] >= r.x - 0.5 && i.clip[2] <= r.right() + 0.5);
        let stray = g.dl.instances.iter().filter(|i| i.rect[1] >= content_top && i.rect[0] >= rects[0].x && i.rect[0] < rects[1].right() && !inside(i)).count();
        let crossing = g.dl.instances.iter().filter(|i| i.clip[0] < rects[1].x - 0.5 && i.clip[2] > rects[1].x + 0.5 && i.rect[1] >= content_top && i.rect[0] >= rects[0].x).count();
        assert_eq!(crossing, 0, "nothing of one panel is drawn across the other at {ms} ms ({stray} unclipped)");
    }
}

#[test]
fn the_tab_search_button_lines_up_with_the_window_buttons() {
    let mut a = crate::ui::harness::app(&["a.txt"]);
    for scale in [1.0, 0.9, 1.25, 1.5] {
        a.on_event(&Event::ScaleChanged(scale), Instant::now());
        a.layout();
        let (actions, close) = (a.layout.actions, a.tabs.panels.caption[2]);
        assert!(actions.w > 0.0);
        let centre = |r: crate::render::Rect| r.y + r.h / 2.0;
        assert!((centre(actions) - centre(close)).abs() <= 0.5, "at {scale}: {} vs {}", centre(actions), centre(close));
    }
}

#[test]
fn f6_walks_every_panel_and_then_the_sidebar() {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("one", false)]);
    app.run_action("panel.open_right", t0());
    assert_eq!(app.tabs.panels.list.len(), 2);
    let (first, second) = (app.order()[0], app.order()[1]);
    assert_eq!(app.tabs.panels.active, second, "the new panel is focused at once");
    assert_eq!(app.focus, Focus::List);
    key(&mut app, Key::F(6), NO);
    assert_eq!(app.tabs.panels.active, first, "F6 moves to the next panel");
    assert_eq!(app.focus, Focus::List);
    key(&mut app, Key::F(6), NO);
    assert_eq!(app.focus, Focus::Sidebar, "after the full turn F6 reaches the sidebar");
    key(&mut app, Key::F(6), NO);
    assert_eq!(app.focus, Focus::List);
    assert_eq!(app.tabs.panels.active, first);
    key(&mut app, Key::F(6), NO);
    assert_eq!(app.tabs.panels.active, second, "and the cycle continues");
}

#[test]
fn with_one_panel_f6_still_toggles_the_sidebar() {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("one", false)]);
    key(&mut app, Key::F(6), NO);
    assert_eq!(app.focus, Focus::Sidebar);
    key(&mut app, Key::F(6), NO);
    assert_eq!(app.focus, Focus::List);
    assert_eq!(app.tabs.panels.list.len(), 1);
}

fn choose_title(app: &mut App, system: bool) {
    let i = crate::ui::settings::index(crate::ui::settings::WINDOW_TITLE).unwrap();
    assert!(crate::ui::settings::SETTINGS[i].set(app, crate::ui::settings::Value::Choice(usize::from(system))));
}

fn decorations_asked(app: &mut App) -> Vec<bool> {
    app.drain_effects().filter_map(|e| if let Effect::Window(crate::ui::WindowCmd::ServerDecorations(on)) = e { Some(on) } else { None }).collect()
}

fn maximizing_double_click(app: &mut App) -> Option<(f32, f32)> {
    let y = app.s(TAB_H) / 2.0;
    let mut x = 0.0;
    while x < 1200.0 {
        if app.hit_test(x, y) == HitArea::Caption && app.hit(x, y) == Hit::None && !app.layout.title.contains(x, y) {
            return Some((x, y));
        }
        x += 2.0;
    }
    None
}

fn linux_app() -> App {
    let mut app = app_at("/tmp");
    app.caps = crate::caps::Caps { unix_paths: true };
    app
}

#[test]
fn a_system_title_on_kde_hides_the_window_buttons_and_the_strip_stops_moving_the_window() {
    let mut flit = linux_app();
    ev(&mut flit, Event::ServerDecorations(true));
    frame(&mut flit);
    let (x, y) = maximizing_double_click(&mut flit).expect("the Flit title bar has empty strip space that moves the window");
    let mut app = linux_app();
    ev(&mut app, Event::ServerDecorations(true));
    assert!(decorations_asked(&mut app).is_empty(), "Flit stays the default");
    choose_title(&mut app, true);
    assert_eq!(decorations_asked(&mut app), vec![true]);
    assert!(app.system_title());
    frame(&mut app);
    assert!(app.tabs.panels.caption.iter().all(|r| r.w == 0.0), "the compositor draws the buttons");
    assert_eq!(app.tabs.panels.right, 1200.0, "the tab strip reaches the window edge");
    for px in (0..1200).step_by(3) {
        let h = app.hit_test(px as f32, y);
        assert!(matches!(h, HitArea::Client), "{px}: {h:?}");
    }
    assert!(!app.accessibility().nodes.iter().any(|n| n.name == S::A11yButtonClose.t()));
    ev(&mut app, Event::MouseDown { x, y, button: MouseButton::Left, clicks: 2 });
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Window(crate::ui::WindowCmd::ToggleMaximize))), "double clicks on the strip leave maximizing to the system title bar");
    for l in app.order().into_iter().map(|id| layout_of(&app, id)) {
        assert!(l.title.right() <= 1200.0 + 0.5);
    }
    choose_title(&mut app, false);
    assert_eq!(decorations_asked(&mut app), vec![false], "switching back works without a restart");
    frame(&mut app);
    assert!(app.tabs.panels.caption.iter().all(|r| r.w > 0.0));
    assert_eq!(app.hit_test(x, y), HitArea::Caption);
}

#[test]
fn the_flit_title_bar_and_a_maximized_window_behave_as_before() {
    let mut app = linux_app();
    ev(&mut app, Event::ServerDecorations(true));
    app.set_maximized(true);
    frame(&mut app);
    assert!(decorations_asked(&mut app).is_empty());
    assert!(!app.system_title());
    assert!(app.tabs.panels.caption.iter().all(|r| r.w > 0.0));
    let caps = app.tabs.panels.caption;
    assert_eq!(app.hit_test(caps[1].x + 1.0, 4.0), HitArea::Maximize);
    let (x, y) = maximizing_double_click(&mut app).expect("empty strip space still moves the window");
    ev(&mut app, Event::MouseDown { x, y, button: MouseButton::Left, clicks: 2 });
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Window(crate::ui::WindowCmd::ToggleMaximize))));
}

#[test]
fn a_system_title_on_gnome_wayland_falls_back_to_flit_and_says_why() {
    let mut app = linux_app();
    let before = app.persisted();
    choose_title(&mut app, true);
    assert!(app.tab().status_text().is_none(), "settings read at startup, before the compositor answers, stay quiet");
    ev(&mut app, Event::ServerDecorations(false));
    assert!(decorations_asked(&mut app).is_empty());
    assert!(!app.system_title());
    frame(&mut app);
    assert!(app.tabs.panels.caption.iter().all(|r| r.w > 0.0), "Flit keeps drawing its buttons");
    let i = crate::ui::settings::index(crate::ui::settings::WINDOW_TITLE).unwrap();
    let setting = &crate::ui::settings::SETTINGS[i];
    assert!(!setting.enabled(&app), "the settings page shows the choice as unavailable");
    assert_eq!(setting.get(&app), crate::ui::settings::Value::Choice(1), "the user's choice is kept for desktops that can draw frames");
    assert_eq!(app.persisted(), before);
    choose_title(&mut app, false);
    choose_title(&mut app, true);
    assert_eq!(app.tab().status_text(), Some(S::SettingsStatusNoSystemTitle.t()));
    assert!(decorations_asked(&mut app).is_empty());
}

#[test]
fn an_x11_window_without_a_wm_keeps_flits_controls_and_repaints_the_disabled_setting() {
    let mut app = linux_app();
    let i = crate::ui::settings::index(crate::ui::settings::WINDOW_TITLE).unwrap();
    let setting = &crate::ui::settings::SETTINGS[i];
    choose_title(&mut app, true);
    assert!(setting.enabled(&app));
    assert!(decorations_asked(&mut app).is_empty());
    app.dirty = false;
    ev(&mut app, Event::ServerDecorations(false));
    assert!(app.dirty, "the open settings page needs to repaint after the asynchronous answer");
    assert!(!setting.enabled(&app));
    assert!(!app.system_title());
    assert_eq!(setting.get(&app), crate::ui::settings::Value::Choice(1));
    assert!(decorations_asked(&mut app).is_empty());
    frame(&mut app);
    let close = app.tabs.panels.caption[2];
    assert_eq!(app.hit_test(close.x + 1.0, close.y + 1.0), HitArea::Close);
}

#[test]
fn windows_never_offers_the_title_setting_and_ignores_it_in_a_shared_settings_file() {
    let mut app = app_at(r"C:\a");
    assert!(!app.caps.unix_paths);
    let i = crate::ui::settings::index(crate::ui::settings::WINDOW_TITLE).unwrap();
    assert!(!crate::ui::settings::SETTINGS[i].offered(app.caps));
    assert!(crate::ui::settings::SETTINGS[i].offered(crate::caps::Caps { unix_paths: true }));
    let before = app.tabs.panels.caption;
    choose_title(&mut app, true);
    frame(&mut app);
    assert!(decorations_asked(&mut app).is_empty());
    assert_eq!(app.tabs.panels.caption, before);
    assert!(app.tab().status_text().is_none());
}

fn split_on_one_folder() -> App {
    let mut app = app_at(r"C:\a");
    deliver(&mut app, &[("one", false)]);
    key(&mut app, Key::Char('S'), CTRL_SHIFT);
    deliver(&mut app, &[("one", false)]);
    app.drain_effects().for_each(drop);
    assert_eq!(app.parked_tabs().count(), 1);
    app
}

fn apply_setting(app: &mut App, id: &str, value: crate::ui::settings::Value) {
    let i = crate::ui::settings::index(id).unwrap();
    app.apply_settings(&[(i, value)]);
}

fn first_tags(t: &Tab) -> u32 {
    t.view.as_ref().unwrap().listing().entries[0].tags
}

fn tag_book(names: &[&str]) -> Arc<crate::tags::Tags> {
    let mut s = crate::tags::TagStore { tags: Vec::new(), files: Default::default() };
    for (k, n) in names.iter().enumerate() {
        s.add(n, crate::tags::COLORS[k].1).unwrap();
    }
    Arc::new(crate::tags::Tags::new(1, &s, &Default::default()))
}

#[test]
fn file_settings_reach_the_tabs_of_every_panel() {
    use crate::ui::settings::Value;
    let mut app = split_on_one_folder();
    let companions = app.tab().view_spec.hide_companions;
    apply_setting(&mut app, "files.show_hidden", Value::Bool(true));
    apply_setting(&mut app, "files.hide_companions", Value::Bool(!companions));
    for t in [app.tab()].into_iter().chain(app.parked_tabs()) {
        assert!(t.view_spec.show_hidden);
        assert_eq!(t.view_spec.hide_companions, !companions);
    }
}

#[test]
fn turning_streams_on_lists_the_folders_of_every_panel_again() {
    let mut app = split_on_one_folder();
    let tabs: Vec<TabId> = [app.tab().id].into_iter().chain(app.parked_tabs().map(|t| t.id)).collect();
    app.toggle_streams(t0());
    assert_eq!(listed(&mut app).into_iter().map(|t| t.0).collect::<Vec<_>>(), tabs);
}

#[test]
fn a_raised_watch_limit_reloads_blind_tabs_of_every_panel() {
    let mut app = split_on_one_folder();
    let (tab, gen) = app.parked_tabs().map(|t| (t.id, t.gen)).next().unwrap();
    app.on_provider_event(ProviderEvent::Unwatched { tab, gen, limit: true }, t0());
    app.watch_limit_raised(&crate::ui::WatchLimit::Raised(524_288), t0());
    assert_eq!(listed(&mut app).into_iter().map(|t| t.0).collect::<Vec<_>>(), [tab]);
}

#[test]
fn tag_changes_reach_the_tabs_of_every_panel() {
    let mut app = split_on_one_folder();
    let changed = |tags, files, dropped| crate::tags::TagEvent::Changed { tags, files, dropped };
    app.on_tags(changed(tag_book(&["A", "B"]), vec![(FsPath::parse(r"C:\a\one").unwrap(), 0b10)], None), t0());
    assert_eq!(first_tags(app.tab()), 0b10);
    assert_eq!(app.parked_tabs().map(first_tags).collect::<Vec<_>>(), [0b10]);
    app.on_tags(changed(tag_book(&["B"]), Vec::new(), Some(0)), t0());
    assert_eq!(first_tags(app.tab()), 0b01);
    assert_eq!(app.parked_tabs().map(first_tags).collect::<Vec<_>>(), [0b01], "tag bits are positions and shift in every panel");
}
