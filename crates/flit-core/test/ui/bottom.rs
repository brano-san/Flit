use super::*;
use crate::input::{Event, Key, Mods, MouseButton};
use crate::sort::Folders;
use crate::ui::{harness, Effect, LayoutMode};
use std::time::{Duration, Instant};

fn bar(app: &App, b: BottomHit) -> Option<Rect> {
    app.layout.bar.iter().find(|x| x.0 == b).map(|x| x.1)
}

fn click(app: &mut App, b: BottomHit) {
    let r = bar(app, b).unwrap_or_else(|| panic!("{b:?} is on the bar"));
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    app.on_event(&Event::MouseMove { x, y }, Instant::now());
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, Instant::now());
    harness::frame(app);
}

fn resort(app: &mut App) {
    let job = app.drain_effects().filter_map(|e| if let Effect::Resort { tab, gen, view, snap } = e { Some((tab, gen, view, snap)) } else { None }).next_back();
    if let Some((tab, gen, view, snap)) = job {
        let mut order = Vec::new();
        crate::sort::sort(&snap.listing, &snap.keys, view, &mut order);
        app.on_resorted(tab, gen, view, snap.listing.len(), order);
    }
    harness::frame(app);
}

#[test]
fn the_bottom_bar_holds_the_filter_counters_order_layout_and_zoom() {
    let app = harness::app(&["a.txt", "b.txt", "c.png"]);
    for b in [BottomHit::Subfolders, BottomHit::Retain, BottomHit::Folders, BottomHit::Files, BottomHit::Order, BottomHit::Layout, BottomHit::Zoom] {
        assert!(bar(&app, b).is_some_and(|r| app.layout.status.contains(r.x + 1.0, r.y + 1.0)), "{b:?}");
    }
    assert!(bar(&app, BottomHit::Elapsed).is_none(), "fast folders show no time");
    let order: Vec<f32> = [BottomHit::Folders, BottomHit::Files, BottomHit::Order, BottomHit::Layout, BottomHit::Zoom].iter().map(|&b| bar(&app, b).unwrap().x).collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "counters, order, layout and zoom run left to right");
    assert!(app.nav.filter.field.right() < bar(&app, BottomHit::Subfolders).unwrap().x);
    assert_eq!(app.filter_placeholder(&Bump::new()), "Filter 3 items...");
    assert_eq!(app.hit(app.nav.filter.field.x + 30.0, app.nav.filter.field.y + 4.0), Hit::FilterField);
}

#[test]
fn counters_hide_folders_and_files_and_show_what_is_left() {
    let mut app = harness::app(&["a.txt", "b.txt", "c.png"]);
    click(&mut app, BottomHit::Files);
    resort(&mut app);
    assert!(app.tab().view_spec.hide_files);
    assert!(app.tab().view.as_ref().unwrap().rows().is_empty());
    assert_eq!(app.bottom_tip(BottomHit::Files), S::TooltipFilesHidden);
    click(&mut app, BottomHit::Files);
    resort(&mut app);
    assert_eq!(app.tab().view.as_ref().unwrap().rows().len(), 3);
    assert_eq!(app.bottom_tip(BottomHit::Folders), S::TooltipFoldersShown);
}

#[test]
fn the_order_button_cycles_folders_first_last_and_mixed() {
    let mut app = harness::app(&["a.txt"]);
    let mut seen = Vec::new();
    for _ in 0..4 {
        click(&mut app, BottomHit::Order);
        seen.push(app.tab().view_spec.sort.folders);
    }
    assert_eq!(seen, [Folders::Last, Folders::Mixed, Folders::HiddenLast, Folders::First]);
    assert_eq!(app.bottom_tip(BottomHit::Order), S::TooltipOrderFirst);
}

#[test]
fn the_zoom_block_scrolls_through_layouts_and_the_layout_button_opens_the_picker() {
    let mut app = harness::app(&["a.txt"]);
    let z = bar(&app, BottomHit::Zoom).unwrap();
    app.on_event(&Event::MouseMove { x: z.x + 5.0, y: z.y + 5.0 }, Instant::now());
    for _ in 0..3 {
        app.on_event(&Event::Wheel { dx: 0.0, dy: 1.0 }, Instant::now());
    }
    assert_eq!((app.tab().mode, app.tab().zoom), (LayoutMode::Grid, 30));
    harness::frame(&mut app);
    app.drain_effects().for_each(drop);
    click(&mut app, BottomHit::Layout);
    let menu = app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m.menu) } else { None }).expect("the picker opens");
    let labels: Vec<String> = menu.iter().filter_map(|m| if let crate::ui::MenuItem::Command { label, .. } = m { Some(label.clone()) } else { None }).collect();
    assert_eq!(&labels[..6], ["Details", "Tree", "List", "M Icons", "L Icons", "XL Icons"]);
}

#[test]
fn the_subfolders_and_retain_toggles_switch_and_the_slow_folders_show_their_time() {
    let mut app = harness::app(&["a.txt"]);
    app.drain_effects().for_each(drop);
    click(&mut app, BottomHit::Subfolders);
    assert!(app.tab().subfolders);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: crate::provider::ProviderRequest::List { view, .. }, .. } if view.deep)));
    click(&mut app, BottomHit::Retain);
    assert!(app.prefs.retain_filter && app.tab().retain_filter);
    assert_eq!(app.bottom_tip(BottomHit::Retain), S::TooltipRetainFilter);
    app.tab_mut().stats.done = Some(Duration::from_millis(1500));
    harness::frame(&mut app);
    assert!(bar(&app, BottomHit::Elapsed).is_some());
    app.on_event(&Event::Key { key: Key::Char('F'), mods: Mods { ctrl: true, ..Mods::default() }, pressed: true }, Instant::now());
    assert_eq!(app.focus, crate::ui::Focus::Filter);
}

#[test]
fn every_bottom_bar_element_shows_a_tooltip() {
    let mut app = harness::app(&["a.txt", "b.txt", "c.png"]);
    let mut hits: Vec<Hit> = app.layout.bar.iter().map(|x| Hit::Bottom(x.0)).collect();
    hits.push(Hit::FilterField);
    assert!(hits.len() >= 8, "{hits:?}");
    let t0 = Instant::now();
    for h in hits {
        app.hover = h;
        app.tip_hover(h, t0);
        app.tip_timer(t0 + Duration::from_secs(2));
        assert!(app.tooltip().is_some(), "{h:?} has a tooltip");
        app.tip_hide();
    }
    app.hover = Hit::Bottom(BottomHit::Folders);
    app.tip_hover(app.hover, t0);
    app.tip_timer(t0 + Duration::from_secs(2));
    assert!(app.tooltip().is_some_and(|t| t.command.is_some()), "a counter names its command too");
}

#[test]
fn the_bar_is_two_pieces_with_the_list_between_and_the_filter_piece_widens_on_focus() {
    let mut app = harness::app(&["a.txt", "b.txt", "c.png"]);
    let [left, right] = app.layout.bar_pieces;
    let status = app.layout.status;
    assert_eq!(left.x, status.x);
    assert_eq!(right.right(), status.right());
    assert!(left.right() + 100.0 < right.x, "the list shows between {left:?} and {right:?}");
    assert!(left.right() >= bar(&app, BottomHit::Retain).unwrap().right());
    assert!(right.x <= bar(&app, BottomHit::Folders).unwrap().x);
    let f = app.nav.filter.field;
    app.on_event(&Event::MouseMove { x: f.x + 30.0, y: f.y + 4.0 }, Instant::now());
    app.on_event(&Event::MouseDown { x: f.x + 30.0, y: f.y + 4.0, button: MouseButton::Left, clicks: 1 }, Instant::now());
    app.on_event(&Event::MouseUp { x: f.x + 30.0, y: f.y + 4.0, button: MouseButton::Left }, Instant::now());
    harness::frame(&mut app);
    assert_eq!((app.nav.filter.field, app.layout.bar_pieces[0]), (f, left), "focus keeps the size of the filter");
    assert!(app.nav.filter.close.w > 0.0, "focus shows the close button");
}

#[test]
fn the_filter_grows_only_for_text_that_does_not_fit_and_stops_at_a_limit() {
    let mut app = at_width(1400, false);
    let idle = app.nav.filter.field.w;
    let mut widths = Vec::new();
    let mut typed = |app: &mut App, text: &str| {
        app.open_filter();
        app.filter_insert(text);
        harness::frame(app);
        let r = app.nav.filter;
        assert_eq!(r.close.right() + 2.0, r.field.right());
        assert_eq!(r.inner.right() + 4.0, r.close.x);
        assert!(r.field.right() < bar(app, BottomHit::Subfolders).unwrap().x);
        widths.push(r.field.w);
        app.tab().filter.as_ref().unwrap().scroll
    };
    assert_eq!(typed(&mut app, "short"), 0.0);
    assert_eq!(typed(&mut app, &"w".repeat(35)), 0.0, "text that fits is shown whole");
    assert!(typed(&mut app, &"w".repeat(400)) > 0.0, "longer text scrolls inside the field");
    assert_eq!(typed(&mut app, &"w".repeat(35)), 0.0, "shorter text comes back whole");
    assert_eq!(typed(&mut app, "short"), 0.0);
    assert_eq!((widths[0], widths[4]), (idle, idle));
    assert!(widths[1] > idle && widths[1] < widths[2], "{widths:?}");
    assert_eq!(widths[1], widths[3]);
    assert_eq!(widths[2], 480.0);
    let mut narrow = at_width(700, false);
    narrow.open_filter();
    narrow.filter_insert(&"w".repeat(400));
    harness::frame(&mut narrow);
    assert!(narrow.nav.filter.field.w <= narrow.layout.status.w / 2.0);
    assert!(narrow.layout.bar_pieces[0].right() <= narrow.layout.bar_pieces[1].x);
}

#[test]
fn a_hidden_counter_is_marked_in_its_own_colour() {
    let mut app = harness::app(&["a.txt", "b.txt"]);
    click(&mut app, BottomHit::Files);
    resort(&mut app);
    let r = bar(&app, BottomHit::Files).unwrap();
    let mut g = crate::text::Gfx::new(crate::text::tests::Mono, 1024);
    app.frame(&mut g, Instant::now());
    let red = crate::theme::DARK.error.0;
    assert!(!g.dl.instances.iter().any(|i| i.color == red && r.contains(i.rect[0], i.rect[1])), "no red cross on the counter");
}

#[test]
fn a_message_that_appears_in_the_bottom_bar_slides_in_once() {
    let mut a = crate::ui::harness::app(&["a.txt", "b.txt"]);
    a.prefs.checkboxes = false;
    let mut g = Gfx::new(crate::text::tests::Mono, 1024);
    let t0 = Instant::now();
    assert!(!a.frame(&mut g, t0));
    a.toggle_row(0);
    let t1 = Instant::now();
    assert!(a.frame(&mut g, t1), "the selection text slides in");
    assert!(a.bar_arrivals.shown(3, t1 + std::time::Duration::from_millis(10)) < 1.0);
    assert!(!a.frame(&mut g, t1 + std::time::Duration::from_millis(300)));
    a.toggle_row(1);
    assert!(!a.frame(&mut g, t1 + std::time::Duration::from_millis(310)), "a changed count does not slide again");
}

#[test]
fn a_changed_counter_rolls_once_to_the_latest_number() {
    let mut r = super::Roll::default();
    let t = Instant::now();
    assert!(r.show(1, "3", true, t).is_none());
    let (old, e) = r.show(1, "4", true, t).unwrap();
    assert_eq!((old.as_str(), e), ("3", 0.0));
    let (_, mid) = r.show(1, "4", true, t + Duration::from_millis(50)).unwrap();
    assert!(mid > 0.0 && mid < 1.0);
    let (old, _) = r.show(1, "5", true, t + Duration::from_millis(60)).unwrap();
    assert_eq!(old, "4", "a quick update rolls from what is shown and nothing queues");
    assert!(r.show(1, "5", true, t + Duration::from_millis(400)).is_none());
    assert!(r.show(2, "9", true, t + Duration::from_millis(410)).is_none(), "another tab shows its own count at once");
    assert!(r.show(2, "10", false, t + Duration::from_millis(420)).is_none(), "no roll while loading or without Animations");
    let mut a = harness::app(&["a.txt", "b.txt"]);
    let mut g = Gfx::new(crate::text::tests::Mono, 1024);
    a.frame(&mut g, t);
    a.open_filter();
    a.filter_insert("a.");
    assert!(a.frame(&mut g, t + Duration::from_millis(10)), "the files counter rolls");
    assert!(!a.frame(&mut g, t + Duration::from_millis(400)));
}

#[test]
fn the_zoom_menu_opens_at_the_zoom_block_right_aligned_inside_the_window_and_scrolls_when_tall() {
    let mut app = harness::app(&["a.txt"]);
    app.on_event(&Event::Resized { width: 1000, height: 300 }, Instant::now());
    harness::frame(&mut app);
    let z = bar(&app, BottomHit::Zoom).unwrap();
    click(&mut app, BottomHit::Zoom);
    let m = app.drain_effects().find_map(|e| if let Effect::ShellMenu(m) = e { Some(m) } else { None }).expect("the picker opens");
    app.on_event(&Event::ShowMenu { items: m.menu, x: m.x, y: m.y, launches: Vec::new(), kind: m.kind, shell: Vec::new(), pending: false }, Instant::now());
    let mut g = crate::text::Gfx::new(crate::text::tests::Mono, 1024);
    app.frame(&mut g, Instant::now());
    let panel = app.menu_panels()[0];
    assert!((panel.right() - z.right()).abs() <= 1.0, "right-aligned to the zoom block: {panel:?} {z:?}");
    assert!(panel.y >= 0.0 && panel.bottom() <= 300.0 && panel.x >= 0.0, "inside the window: {panel:?}");
    let before = g.dl.instances.len();
    assert!(before > 0);
    app.on_event(&Event::MouseMove { x: panel.x + 20.0, y: panel.y + 20.0 }, Instant::now());
    app.on_event(&Event::Wheel { dx: 0.0, dy: -1.0 }, Instant::now());
    assert!(app.menu_scroll() > 0.0, "a menu taller than the window scrolls");
}

#[test]
fn the_filter_field_has_no_fill_of_its_own_and_reads_as_one_field_with_its_piece() {
    let mut app = harness::app(&["a.txt"]);
    let mut g = crate::text::Gfx::new(crate::text::tests::Mono, 1024);
    app.frame(&mut g, Instant::now());
    let f = app.nav.filter.field;
    assert!(f.w > 0.0);
    let t = app.look.palette.base;
    let filled = g.dl.instances.iter().any(|i| i.color == t.input_bg.0 && (i.rect[0] - f.x).abs() < 1.0 && (i.rect[2] - f.w).abs() < 1.0);
    assert!(!filled, "the field is drawn as an outline on the bar piece, without a second colour");
    app.open_filter();
    let mut g = crate::text::Gfx::new(crate::text::tests::Mono, 1024);
    app.frame(&mut g, Instant::now());
    let own = |color: crate::render::Color| g.dl.instances.iter().filter(|i| i.color == color.0 && (i.rect[0] - f.x).abs() < 1.0 && (i.rect[2] - f.w).abs() < 1.0).count();
    assert_eq!(own(t.input_bg), 0, "typing adds no fill either");
    assert!(own(t.input_border) > 0, "typing draws only an outline");
}

#[test]
fn a_folder_without_live_updates_shows_a_warning_that_raises_the_limit_once_and_reloads() {
    let mut app = harness::app(&["a.txt"]);
    let now = Instant::now();
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(crate::provider::ProviderEvent::Unwatched { tab, gen: gen + 1, limit: true }, now);
    harness::frame(&mut app);
    assert!(bar(&app, BottomHit::LiveOff).is_none(), "a notice for another load is ignored");
    app.on_provider_event(crate::provider::ProviderEvent::Unwatched { tab, gen, limit: true }, now);
    harness::frame(&mut app);
    assert_eq!(app.bottom_tip(BottomHit::LiveOff), S::TooltipLiveOffLimit);
    click(&mut app, BottomHit::LiveOff);
    click(&mut app, BottomHit::LiveOff);
    let asks = app.drain_effects().filter(|e| matches!(e, Effect::Settings(crate::ui::SettingsCmd::RaiseWatchLimit))).count();
    assert_eq!(asks, 1, "a second click while the password prompt is open asks nothing more");
    app.watch_limit_raised(&WatchLimit::Raised(524_288), now);
    assert!(app.tab().gen > gen, "the folder loads again and is watched again");
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Provider { req: crate::provider::ProviderRequest::Watch { path: Some(_), .. }, .. })));
    assert!(app.tab().status_text().is_some_and(|m| m.contains("524288")), "{:?}", app.tab().status_text());
    harness::frame(&mut app);
    assert!(bar(&app, BottomHit::LiveOff).is_none(), "the warning goes with the reload");
}

#[test]
fn other_watch_failures_offer_nothing_to_raise_and_a_cancelled_prompt_leaves_tabs_alone() {
    let mut app = harness::app(&["a.txt"]);
    let now = Instant::now();
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(crate::provider::ProviderEvent::Unwatched { tab, gen, limit: false }, now);
    harness::frame(&mut app);
    assert_eq!(app.bottom_tip(BottomHit::LiveOff), S::TooltipLiveOff);
    click(&mut app, BottomHit::LiveOff);
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Settings(crate::ui::SettingsCmd::RaiseWatchLimit))));
    app.watch_limit_raised(&WatchLimit::Cancelled, now);
    app.watch_limit_raised(&WatchLimit::Raised(524_288), now);
    assert_eq!(app.tab().gen, gen, "a folder that failed for another reason is not reloaded");
    assert!(app.tab().status_text().is_none(), "a window that did not ask shows no message");
    assert!(bar(&app, BottomHit::LiveOff).is_some());
}

fn at_width(width: u32, sidebar: bool) -> App {
    let mut app = harness::app(&["a.txt", "b.txt", "c.png"]);
    if app.nav.sidebar.state.sidebar != sidebar {
        app.run_action("quick_access.toggle", Instant::now());
    }
    app.animations = false;
    app.on_event(&Event::Resized { width, height: 600 }, Instant::now());
    harness::frame(&mut app);
    app
}

fn message_width(app: &App) -> f32 {
    let end = [BottomHit::Folders, BottomHit::Files, BottomHit::Order].iter().find_map(|&b| bar(app, b)).map_or(app.layout.status.right() - 6.0, |r| r.x);
    end - app.layout.bar_pieces[1].x - 10.0
}

#[test]
fn an_error_keeps_a_readable_width_in_narrow_windows_and_its_tooltip_has_the_whole_text() {
    for width in [480, 700] {
        let mut app = at_width(width, true);
        let text = "Search is unavailable: the service did not answer in time";
        app.status_error(text);
        harness::frame(&mut app);
        let shown = message_width(&app);
        let alone = app.layout.bar.iter().all(|(b, _)| matches!(b, BottomHit::Subfolders | BottomHit::Retain));
        assert!(shown >= 100.0 || alone, "{shown} px at {width}");
        let r = app.layout.status_text;
        assert_eq!(app.hit(r.x + 2.0, r.y + 4.0), Hit::StatusText);
        assert_eq!(app.tip_text(Hit::StatusText).unwrap().line, text);
        assert!(app.nav.filter.field.w >= super::super::filter::MIN_W.min(app.layout.status.w / 3.0));
    }
}

#[test]
fn undo_after_a_delete_stays_on_a_narrow_bar() {
    let mut app = at_width(480, true);
    let path = crate::path::FsPath::parse(r"C:\Work\a.txt").unwrap();
    app.start_op(crate::provider::FileOp::Trash(vec![path.clone()]), crate::undo::Origin::Fresh, crate::ui::ops::Then::Nothing);
    let (tab, id, op) = app.drain_effects().find_map(|e| if let Effect::Provider { req: crate::provider::ProviderRequest::Op { tab, id, op, .. }, .. } = e { Some((tab, id, op)) } else { None }).unwrap();
    let report = crate::provider::OpReport::new(op, vec![(path.clone(), crate::path::FsPath::parse(r"C:\$Recycle.Bin\S\$R1").unwrap())]);
    app.on_provider_event(crate::provider::ProviderEvent::OpDone { tab, id, error: None, report: Some(report) }, Instant::now());
    harness::frame(&mut app);
    let undo = bar(&app, BottomHit::Undo).expect("Undo is offered");
    assert!(undo.x >= app.layout.bar_pieces[0].right());
}

#[test]
fn bottom_bar_items_never_cover_each_other() {
    for sidebar in [false, true] {
        for width in (if sidebar { 480 } else { 300 }..=900).step_by(20) {
            for (message, typed) in [(None, false), (None, true), (Some("The folder cannot be opened right now"), false), (Some("The folder cannot be opened right now"), true)] {
                let mut app = at_width(width, sidebar);
                if typed {
                    app.open_filter();
                    app.filter_insert(&"w".repeat(200));
                }
                if let Some(m) = message {
                    app.status_error(m);
                }
                harness::frame(&mut app);
                let mut items: Vec<(f32, f32)> = app.layout.bar.iter().map(|(_, r)| (r.x, r.right())).collect();
                items.push((app.nav.filter.field.x, app.nav.filter.field.right()));
                items.sort_by(|a, b| a.0.total_cmp(&b.0));
                assert!(items.windows(2).all(|w| w[0].1 <= w[1].0), "sidebar {sidebar}, {width} px, {message:?}: {items:?}");
                assert!(app.layout.bar_pieces[0].right() <= app.layout.bar_pieces[1].x, "sidebar {sidebar}, {width} px, {message:?}");
            }
        }
    }
}

#[test]
fn the_filter_shows_no_number_without_a_listing() {
    let mut app = harness::app(&["a.txt"]);
    app.go_home_page(false, Instant::now());
    assert_eq!(app.filter_placeholder(&Bump::new()), "Filter...");
}

#[test]
fn keeping_the_filter_and_raising_the_watch_limit_are_commands() {
    let mut app = harness::app(&["a.txt"]);
    let now = Instant::now();
    assert!(app.run_action("filter.retain", now));
    assert!(app.prefs.retain_filter && app.tab().retain_filter);
    assert!(app.run_action("filter.retain", now));
    assert!(!app.prefs.retain_filter && !app.tab().retain_filter);
    let asks = |app: &mut App| app.drain_effects().filter(|e| matches!(e, Effect::Settings(crate::ui::SettingsCmd::RaiseWatchLimit))).count();
    app.caps.unix_paths = true;
    app.run_action("folder.raise_watch_limit", now);
    assert_eq!(asks(&mut app), 0, "a watched folder needs no higher limit");
    let (tab, gen) = (app.tab().id, app.tab().gen);
    app.on_provider_event(crate::provider::ProviderEvent::Unwatched { tab, gen, limit: true }, now);
    assert!(app.run_action("folder.raise_watch_limit", now));
    assert_eq!(asks(&mut app), 1);
}
