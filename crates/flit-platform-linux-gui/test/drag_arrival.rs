use super::*;

#[test]
fn the_window_receives_paths_on_entry_and_when_the_drop_menu_mode_changes() {
    let files = vec![FsPath::parse("/tmp/a").unwrap(), FsPath::parse("/tmp/b").unwrap()];
    for event in [Arrival::Enter, Arrival::Over, Arrival::Drop, Arrival::LateDrop] {
        for (previous, ask) in [(true, true), (true, false), (false, true), (false, false)] {
            let enter = event.enter(&files, (3.0, 7.0), Mods::default(), OFFERED_TO_FLIT, ask, previous);
            if matches!(event, Arrival::Enter) || ask != previous {
                let Some(DragEvent::Enter { paths, x, y, allowed, right, .. }) = enter else { panic!() };
                assert_eq!(paths, files);
                assert_eq!((x, y, allowed, right), (3.0, 7.0, OFFERED_TO_FLIT, ask));
            } else {
                assert!(enter.is_none());
            }
        }
    }
}

#[test]
fn an_empty_list_still_announces_external_content() {
    let enter = Arrival::Enter.enter(&[], (0.0, 0.0), Mods::default(), drop_effect::COPY, false, false);
    assert!(matches!(enter, Some(DragEvent::Enter { paths, allowed: drop_effect::COPY, .. }) if paths.is_empty()));
}

#[test]
fn outgoing_files_offer_encoded_uri_list_data_to_the_drag_target() {
    use winit::data_transfer::SendData;
    let paths = [FsPath::parse_exact(b"/tmp/a b").unwrap(), FsPath::parse_exact(b"/tmp/b%").unwrap()];
    let data = file_drag_data(&paths);
    let types: Vec<_> = data.available_types().iter().map(|kind| kind.hint()).collect();
    assert_eq!(types, [Some(TypeHint::UriList)]);
    assert_eq!(data.data_for_type(&TypeHint::UriList), Some(SendData::String("file:///tmp/a%20b\r\nfile:///tmp/b%25\r\n".into())));
    assert!(data.data_for_type(&TypeHint::Plaintext).is_none());
}

#[test]
fn releasing_before_the_last_invalid_reply_rejects_an_xds_only_drop() {
    for action in [None, Some(DndAction::Ask), Some(DndAction::Copy)] {
        let mut payload = Payload::Fetching { kinds: vec![TypeHint::UriList].into_iter(), released: None };
        assert!(payload.defer_drop(action));
        let Payload::Fetching { kinds, .. } = &mut payload else { panic!() };
        assert!(crate::dropped::interpret(kinds.next(), b"").is_none());
        assert_eq!(kinds.len(), 0);
        assert!(payload.fallback(true).is_none());
    }
}

#[test]
fn direct_save_is_available_while_the_source_is_still_dragging() {
    let payload = Payload::Fetching { kinds: Vec::new().into_iter(), released: None };
    assert!(matches!(payload.fallback(true), Some(Payload::Content(None))));
    assert!(payload.fallback(false).is_none());
}
