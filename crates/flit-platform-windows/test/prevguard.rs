use super::*;

#[test]
fn the_list_survives_a_round_trip_and_ignores_case() {
    let mut list = BTreeMap::new();
    list.insert("{A1B2C3D4-E5F6-7890-ABCD-EF1234567890}".to_owned(), r"C:\Program Files\Readest\readest_thumbnail.dll|1024|1700000000".to_owned());
    let back = parse(&render(&list));
    assert_eq!(back, list);
    assert!(still_blocked(&back, "{a1b2c3d4-e5f6-7890-abcd-ef1234567890}", r"C:\Program Files\Readest\readest_thumbnail.dll|1024|1700000000"));
}

#[test]
fn an_updated_handler_is_tried_again() {
    let list = parse("{A1B2C3D4-E5F6-7890-ABCD-EF1234567890}\tC:\\r.dll|1024|1700000000\n");
    assert!(!still_blocked(&list, "{A1B2C3D4-E5F6-7890-ABCD-EF1234567890}", "C:\\r.dll|2048|1800000000"), "a new build of the handler gets another chance");
    assert!(!still_blocked(&list, "{00000000-0000-0000-0000-000000000000}", ""), "other handlers are never blocked");
}

#[test]
fn broken_lines_are_skipped() {
    let list = parse("garbage\n\t\n{X}\tstamp\r\n");
    assert_eq!(list.len(), 1);
    assert_eq!(list.get("{X}").map(String::as_str), Some("stamp"));
}

#[test]
fn local_server_commands_name_their_program() {
    assert_eq!(command_program(r#""C:\Program Files\App\app.exe" -Embedding"#), r"C:\Program Files\App\app.exe");
    assert_eq!(command_program(r"C:\PROGRA~1\App\app.exe /automation"), r"C:\PROGRA~1\App\app.exe");
    assert_eq!(command_program(r"C:\App\app.exe"), r"C:\App\app.exe");
}

#[test]
fn only_preview_surrogates_are_ever_ended() {
    let own = unsafe { GetCurrentProcessId() };
    assert!(!is_surrogate(own) && !end_surrogate(own), "Flit never ends itself");
    let mut child = std::process::Command::new("cmd").args(["/c", "ping", "-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    assert!(!end_surrogate(child.id()), "an ordinary program is left running");
    assert!(child.try_wait().unwrap().is_none());
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn blocking_is_remembered_until_the_handler_changes() {
    let clsid = "{0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0}";
    assert!(!blocked(clsid));
    block(clsid);
    assert!(blocked(clsid));
    let saved = std::fs::read_to_string(store().unwrap()).unwrap();
    assert!(saved.contains(clsid));
    with_list(|list| list.insert(clsid.to_owned(), "an older build".to_owned()));
    assert!(!blocked(clsid), "a different stamp unblocks the handler");
    assert!(!std::fs::read_to_string(store().unwrap()).unwrap().contains(clsid));
    let _ = std::fs::remove_file(store().unwrap());
}
