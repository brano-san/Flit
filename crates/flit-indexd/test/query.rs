use super::print_results;
use flit_proto::{listing::EntryBatch, write_frame, ProtoError};
use flit_search::proto::Message;
use std::time::Instant;

fn rows(name: &[u8], dirs: Vec<Vec<u8>>) -> Vec<u8> {
    let mut entries = EntryBatch::default();
    entries.push(name, flit_core::Meta { size: 42, ..Default::default() });
    let mut wire = Vec::new();
    write_frame(&mut wire, &Message::Rows { gen: 1, from: 0, entries, dirs }).unwrap();
    wire
}

#[test]
fn query_output_respects_native_names_and_separators() {
    let wire = rows(br"part:1\report", vec![br"/tmp/sub\".to_vec()]);
    let mut out = Vec::new();
    let result = print_results(&mut wire.as_slice(), &mut out, Instant::now());
    if cfg!(windows) {
        assert!(result.is_err() && out.is_empty());
    } else {
        result.unwrap();
        assert_eq!(out, b"          42  /tmp/sub\\/part:1\\report\n");
    }
    let wire = rows(b"report", vec![b"data".to_vec()]);
    let mut out = Vec::new();
    print_results(&mut wire.as_slice(), &mut out, Instant::now()).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), format!("          42  data{}report\n", std::path::MAIN_SEPARATOR));
}

#[test]
fn mismatched_directories_are_rejected_before_emitting_any_rows() {
    for dirs in [vec![], vec![b"a".to_vec(), b"b".to_vec()]] {
        let wire = rows(b"report", dirs);
        let mut out = Vec::new();
        let err = print_results(&mut wire.as_slice(), &mut out, Instant::now()).unwrap_err();
        assert!(matches!(err.downcast_ref::<ProtoError>(), Some(ProtoError::Invalid(_))));
        assert!(out.is_empty());
    }
}

#[test]
fn query_errors_propagate_from_both_ends_of_the_stream() {
    let mut wire = Vec::new();
    write_frame(&mut wire, &Message::Error { gen: 1, message: "invalid regex".into() }).unwrap();
    let error = print_results(&mut wire.as_slice(), &mut Vec::new(), Instant::now()).unwrap_err();
    assert_eq!(error.to_string(), "invalid regex");
    let wire = rows(b"a", vec![b"dir".to_vec()]);
    let error = print_results(&mut wire.as_slice(), &mut &mut [][..], Instant::now()).unwrap_err();
    assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::WriteZero);
}
