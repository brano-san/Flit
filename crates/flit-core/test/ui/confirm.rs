use super::*;
use crate::input::Key;
use crate::provider::ProviderRequest;
use crate::ui::{harness, Effect, Hit, WindowCmd};

fn pinned() -> (App, Location) {
    let mut a = harness::app(&["a.txt"]);
    let loc = Location::parse("C:\\Work").unwrap();
    a.toggle_pin(loc.clone());
    harness::frame(&mut a);
    (a, loc)
}

fn ask(a: &mut App, loc: &Location) -> Confirm {
    a.ask(Rect::new(100.0, 100.0, 24.0, 24.0), ("Remove item from list?", "Yes"), true, Confirmed::Unpin(loc.clone()), Instant::now());
    a.dialogs.confirm.clone().expect("the popover is open")
}

fn click(a: &mut App, r: Rect) {
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let now = Instant::now();
    a.on_event(&Event::MouseMove { x, y }, now);
    a.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, now);
    a.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, now);
}

fn is_pinned(a: &App, loc: &Location) -> bool {
    a.nav.sidebar.state.pinned.contains(loc)
}

#[test]
fn only_the_confirm_button_runs_the_action() {
    let (mut a, loc) = pinned();
    let c = ask(&mut a, &loc);
    assert!(c.rect.y >= 124.0, "the popover opens under the element");
    assert!(c.buttons[0].x < c.buttons[1].x && c.buttons[0].w == c.buttons[1].w, "confirm on the left, Cancel on the right, equal widths");
    click(&mut a, c.buttons[1]);
    assert!(a.dialogs.confirm.is_none() && is_pinned(&a, &loc), "Cancel closes and keeps the item");
    ask(&mut a, &loc);
    a.on_event(&Event::Key { key: Key::Escape, mods: Default::default(), pressed: true }, Instant::now());
    assert!(a.dialogs.confirm.is_none() && is_pinned(&a, &loc), "Escape dismisses");
    ask(&mut a, &loc);
    click(&mut a, Rect::new(900.0, 500.0, 4.0, 4.0));
    assert!(a.dialogs.confirm.is_none() && is_pinned(&a, &loc), "a click elsewhere dismisses");
    let c = ask(&mut a, &loc);
    click(&mut a, c.buttons[0]);
    assert!(a.dialogs.confirm.is_none() && !is_pinned(&a, &loc), "Yes removes the item");
}

#[test]
fn the_sidebar_asks_before_unpinning_and_pins_at_once() {
    let (mut a, loc) = pinned();
    let i = a.nav.sidebar.items.iter().position(|it| it.loc == loc).expect("a pinned row");
    a.toggle_pin_item(i, Instant::now());
    assert!(a.dialogs.confirm.is_some() && is_pinned(&a, &loc), "removing asks first");
    a.on_event(&Event::Key { key: Key::Enter, mods: Default::default(), pressed: true }, Instant::now());
    assert!(!is_pinned(&a, &loc), "Enter confirms");
    assert_eq!(a.hover, Hit::None);
}

#[test]
fn accessibility_confirmations_are_modal_and_reject_stale_buttons() {
    use crate::a11y::Role;
    let (mut a, loc) = pinned();
    let background = a.accessibility().by_name(S::A11yButtonNewTab.t()).unwrap().id;
    let now = Instant::now();
    for action in [Confirmed::Quit, Confirmed::Pick(crate::FsPath::parse("/file").unwrap()), Confirmed::Unpin(loc.clone())] {
        a.ask(Rect::default(), ("Question", "Yes"), true, action, now);
        let tree = a.accessibility();
        let dialog = tree.by_name("Question").unwrap();
        assert_eq!(dialog.role, Role::Dialog);
        assert_eq!(dialog.children.len(), 2);
        a.on_event(&Event::Invoke(background), now);
        assert_eq!(a.tabs.items.len(), 1);
        assert!(a.dialogs.confirm.is_some());
        a.on_event(&Event::Invoke(tree.nodes[dialog.children[1]].id), now);
        assert!(a.dialogs.confirm.is_none());
        assert!(is_pinned(&a, &loc));
    }
    ask(&mut a, &loc);
    let stale = a.accessibility().by_name("Yes").unwrap().id;
    a.dismiss_confirm();
    ask(&mut a, &loc);
    a.on_event(&Event::Invoke(stale), now);
    assert!(is_pinned(&a, &loc));
    let yes = a.accessibility().by_name("Yes").unwrap().id;
    a.on_event(&Event::Invoke(yes), now);
    assert!(!is_pinned(&a, &loc));
}

fn press(a: &mut App, key: Key) {
    a.on_event(&Event::Key { key, mods: Default::default(), pressed: true }, Instant::now());
}

fn focused(a: &mut App) -> String {
    let t = a.accessibility();
    t.nodes[t.focus.unwrap()].name.clone()
}

fn closing(cmd: WindowCmd) -> (App, crate::provider::OpCtl) {
    let mut a = harness::app(&["a.txt"]);
    a.paste();
    let ctl = a.drain_effects().find_map(|e| if let Effect::Provider { req: ProviderRequest::Op { ctl, .. }, .. } = e { Some(ctl) } else { None }).unwrap();
    match cmd {
        WindowCmd::Quit => a.quit_app(Instant::now()),
        _ => a.close_window(Instant::now()),
    }
    (a, ctl)
}

#[test]
fn closing_with_running_operations_starts_on_keeping_the_window_and_enter_keeps_it() {
    for cmd in [WindowCmd::Close, WindowCmd::Quit] {
        let (mut a, ctl) = closing(cmd);
        assert_eq!(focused(&mut a), S::UiCloseKeep.t());
        press(&mut a, Key::Enter);
        assert!(a.dialogs.confirm.is_none() && !ctl.is_cancelled());
        assert!(a.drain_effects().any(|e| matches!(e, Effect::Window(WindowCmd::KeepOpen))));
    }
}

#[test]
fn keys_reach_both_buttons_of_a_confirmation_and_run_the_selected_one() {
    for (moves, key) in [(vec![Key::Tab], Key::Enter), (vec![Key::Left], Key::Space), (vec![Key::Right, Key::Left, Key::Tab], Key::Enter)] {
        let (mut a, ctl) = closing(WindowCmd::Close);
        moves.into_iter().for_each(|k| press(&mut a, k));
        assert_eq!(focused(&mut a), S::UiCloseCancel.t());
        press(&mut a, key);
        assert!(ctl.is_cancelled());
        assert!(a.drain_effects().any(|e| matches!(e, Effect::Window(WindowCmd::Close))));
    }
}

#[test]
fn enter_runs_the_button_that_accessibility_or_the_pointer_selected() {
    let (mut a, loc) = pinned();
    ask(&mut a, &loc);
    let cancel = a.accessibility().by_name(S::WidgetsCancel.t()).unwrap().id;
    a.on_event(&Event::A11yFocus(cancel), Instant::now());
    press(&mut a, Key::Enter);
    assert!(a.dialogs.confirm.is_none() && is_pinned(&a, &loc));
    let c = ask(&mut a, &loc);
    a.on_event(&Event::MouseMove { x: c.buttons[1].x + 2.0, y: c.buttons[1].y + 2.0 }, Instant::now());
    a.on_event(&Event::MouseMove { x: 900.0, y: 500.0 }, Instant::now());
    assert_eq!(focused(&mut a), S::WidgetsCancel.t(), "the choice stays when the pointer leaves");
    press(&mut a, Key::Enter);
    assert!(is_pinned(&a, &loc));
}
