use super::*;
use crate::listing::{DirSnapshot, Listing, Meta};
use crate::sort::{CaseMode, SortKeys, ViewSpec};
use crate::ui::harness::{app, frame};
use std::time::Duration;

#[test]
fn double_click_returns_a_file_instead_of_launching_it() {
    let mut app = app(&["file.png", "other.txt"]);
    app.start_picker(Request::default());
    app.click_row(0, MouseButton::Left, 2, Instant::now());
    let effects: Vec<_> = app.drain_effects().collect();
    assert!(effects.iter().any(|e| matches!(e, Effect::Picked { paths, .. } if paths[0].file_name() == b"file.png")));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Provider { req: crate::provider::ProviderRequest::Open { .. }, .. })));
}

#[test]
fn file_picker_filter_hides_non_matches_and_escape_cancels() {
    let mut app = app(&["file.png", "other.txt"]);
    let request = Request::from_cli(vec![b"--filter".to_vec(), b"*.png".to_vec()]).unwrap();
    app.start_picker(request);
    assert_eq!(app.tab().view.as_ref().unwrap().rows().len(), 1);
    app.on_event(&Event::Key { key: Key::Escape, pressed: true, mods: Default::default() }, Instant::now());
    let effects: Vec<_> = app.drain_effects().collect();
    assert!(effects.iter().any(|e| matches!(e, Effect::Window(crate::ui::WindowCmd::Close))));
    assert!(!effects.iter().any(|e| matches!(e, Effect::Picked { .. })));
}

#[test]
fn file_filter_changes_only_after_an_option_is_confirmed() {
    let mut app = app(&["file.png", "other.txt", "picture.jpg"]);
    let filters = [("PNG", "*.png"), ("Text", "*.txt"), ("JPEG", "*.jpg")].map(|(label, pattern)| Filter { label: label.into(), patterns: vec![pattern.into()], mime_types: Vec::new() }).to_vec();
    app.start_picker(Request { filters, ..Request::default() });
    frame(&mut app);
    let now = Instant::now();
    let filter = Control::Filter.id();
    let listed = |app: &App| {
        let view = app.tab().view.as_ref().unwrap();
        view.listing().name(view.rows()[0]).to_vec()
    };
    app.on_event(&Event::Invoke(filter), now);
    assert_eq!(listed(&app), b"file.png");
    frame(&mut app);
    app.on_event(&Event::Key { key: Key::Escape, pressed: true, mods: Default::default() }, now);
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Window(crate::ui::WindowCmd::Close))));
    assert_eq!(listed(&app), b"file.png");
    app.on_event(&Event::Invoke(filter), now);
    frame(&mut app);
    for key in [Key::End, Key::Enter] {
        app.on_event(&Event::Key { key, pressed: true, mods: Default::default() }, now);
    }
    assert_eq!(listed(&app), b"picture.jpg");
    let tree = app.accessibility();
    let node = &tree.nodes[tree.find(filter).unwrap()];
    assert_eq!((node.role, node.value.as_str()), (crate::a11y::Role::ComboBox, "JPEG"));
}

#[test]
fn portal_option_selects_an_enum_value_and_toggles_a_boolean() {
    use crate::pick::Choice;
    let mut app = app(&["file.png"]);
    let choices = vec![
        Choice { id: "encoding".into(), label: "Encoding".into(), values: vec![("default".into(), "Automatic".into()), ("utf8".into(), "UTF-8".into()), ("latin1".into(), "Latin-1".into())], selected: 0 },
        Choice { id: "fallback".into(), label: "Fallback".into(), values: vec![("false".into(), String::new()), ("true".into(), String::new())], selected: 0 },
    ];
    app.start_picker(Request { choices, ..Request::default() });
    frame(&mut app);
    let now = Instant::now();
    let tree = app.accessibility();
    let option = &tree.nodes[tree.find(Control::Choice(0).id()).unwrap()];
    assert_eq!((option.role, option.name.as_str(), option.value.as_str()), (crate::a11y::Role::ComboBox, "Encoding", "Automatic"));
    let (x, y) = (option.bounds.x + option.bounds.w / 2.0, option.bounds.y + option.bounds.h / 2.0);
    app.on_event(&Event::MouseDown { x, y, button: MouseButton::Left, clicks: 1 }, now);
    app.on_event(&Event::MouseUp { x, y, button: MouseButton::Left }, now);
    frame(&mut app);
    let panels = app.menu_panels();
    assert_eq!((panels[0].x, panels[0].w), (option.bounds.x, option.bounds.w));
    for key in [Key::End, Key::Enter] {
        app.on_event(&Event::Key { key, pressed: true, mods: Default::default() }, now);
    }
    app.on_event(&Event::Invoke(Control::Choice(1).id()), now);
    app.click_row(0, MouseButton::Left, 2, now);
    let expected = [("encoding".to_owned(), "latin1".to_owned()), ("fallback".to_owned(), "true".to_owned())];
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Picked { choices, .. } if choices == expected)));
}

#[test]
fn down_and_enter_choose_a_file_with_the_keyboard() {
    let mut app = app(&["file.png"]);
    app.start_picker(Request::default());
    let now = Instant::now();
    for key in [Key::Down, Key::Enter] {
        app.on_event(&Event::Key { key, pressed: true, mods: Default::default() }, now);
    }
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Picked { paths, .. } if paths[0].file_name() == b"file.png")));
}

#[test]
fn narrow_save_dialog_exposes_the_name_and_confirms_replacing_an_existing_file() {
    let mut app = app(&["file.png"]);
    app.start_picker(Request::from_cli(vec![b"--save".to_vec(), b"file.png".to_vec()]).unwrap());
    let now = Instant::now();
    app.on_event(&Event::Resized { width: 540, height: 400 }, now);
    frame(&mut app);
    let tree = app.accessibility();
    let name = tree.find(Control::Name.id()).unwrap();
    let save = tree.find(Control::Accept.id()).unwrap();
    assert_eq!(tree.nodes[name].value, "file.png");
    assert!(tree.nodes[name].bounds.bottom() <= tree.nodes[save].bounds.y);
    assert!(tree.nodes[name].bounds.w >= 200.0);
    app.on_event(&Event::Invoke(Control::Accept.id()), now);
    assert!(app.dialogs.confirm.is_some());
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Picked { .. })));
    app.on_event(&Event::Key { key: Key::Enter, pressed: true, mods: Default::default() }, now);
    assert!(app.drain_effects().any(|e| matches!(e, Effect::Picked { paths, .. } if paths[0].file_name() == b"file.png")));
}

#[test]
fn picker_filters_a_directory_by_file_type_and_keeps_unclassified_files_visible() {
    let mut app = app(&["README", "photo.jpg", "unknown"]);
    let mut snap = (**app.tab().view.as_ref().unwrap().snap()).clone();
    let classify = |name: &[u8]| match name {
        b"README" => Some(vec!["text/x-readme".into(), "text/plain".into()]),
        b"photo.jpg" => Some(vec!["image/jpeg".into()]),
        _ => None,
    };
    for i in 0..snap.listing.len() as u32 {
        if let Some(types) = classify(snap.listing.name(i)) {
            snap.listing.picker_mime.insert(i, types.into());
        }
    }
    app.apply_snapshot(0, Arc::new(snap));
    app.start_picker(Request { filters: vec![Filter { label: "Text".into(), patterns: Vec::new(), mime_types: vec!["text/plain".into()] }], ..Request::default() });
    let view = app.tab().view.as_ref().unwrap();
    let visible: Vec<_> = view.rows().iter().map(|&i| view.listing().name(i)).collect();
    assert_eq!(visible, [b"README".as_slice(), b"unknown"]);
}

#[test]
fn enter_on_a_folder_in_a_save_dialog_opens_it_and_saves_nothing() {
    let mut app = app(&[]);
    let mut listing = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    let i = listing.push(b"Reports", Meta { attrs: crate::listing::attr::DIR, ..Default::default() });
    keys.push(listing.name(i));
    let t = app.tab();
    let snap = DirSnapshot { gen: t.gen, path: t.location().path().clone(), listing, keys, order: vec![0], view: ViewSpec::default(), done: true, error: None, elapsed: Duration::ZERO };
    t.slot.publish(Arc::new(snap));
    app.poll();
    app.start_picker(Request::from_cli(vec![b"--save".to_vec(), b"file.png".to_vec()]).unwrap());
    let v = app.tab_mut().view.as_mut().unwrap();
    v.set_selected(0, true);
    v.focus = Some(0);
    app.dialogs.picker.as_mut().unwrap().focused = None;
    app.on_event(&Event::Key { key: Key::Enter, pressed: true, mods: Default::default() }, Instant::now());
    assert!(!app.drain_effects().any(|e| matches!(e, Effect::Picked { .. })));
    assert!(app.dialogs.picker.is_some());
    assert_eq!(app.current_location().file_name(), b"Reports");
}
