use crate::skip::skip;
use super::*;
use x11rb::protocol::xproto::Window;

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

fn get<'a>(payload: &'a Payload, mime: &str) -> &'a [u8] {
    &payload.iter().find(|(t, _)| t == mime).unwrap().1
}

#[test]
fn copied_files_are_offered_in_every_file_manager_format() {
    let paths = [p("/home/u/a b.txt"), p("/home/u/ж")];
    let copy = payload(&paths, false);
    assert_eq!(copy.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), [GNOME, KDE_CUT, URI_LIST, TEXT, PLAIN]);
    assert_eq!(get(&copy, GNOME), b"copy\nfile:///home/u/a%20b.txt\nfile:///home/u/%D0%B6");
    assert_eq!(get(&copy, KDE_CUT), b"0");
    assert_eq!(get(&copy, URI_LIST), b"file:///home/u/a%20b.txt\r\nfile:///home/u/%D0%B6\r\n");
    assert_eq!(get(&copy, TEXT), "/home/u/a b.txt\n/home/u/ж".as_bytes());
    assert_eq!(get(&copy, PLAIN), get(&copy, TEXT));
    let cut = payload(&paths[..1], true);
    assert_eq!(get(&cut, GNOME), b"cut\nfile:///home/u/a%20b.txt");
    assert_eq!(get(&cut, KDE_CUT), b"1");
}

fn typed(list: &[(&str, &[u8])]) -> Vec<(String, Vec<u8>)> {
    list.iter().map(|(t, b)| (t.to_string(), b.to_vec())).collect()
}

#[test]
fn files_from_other_file_managers_keep_their_cut_marker() {
    let nautilus = typed(&[(GNOME, b"cut\nfile:///tmp/a\nfile:///tmp/b"), (URI_LIST, b"file:///tmp/a\r\nfile:///tmp/b\r\n")]);
    assert_eq!(files(&nautilus), Some((vec![p("/tmp/a"), p("/tmp/b")], true)));
    let dolphin = typed(&[(URI_LIST, b"file:///tmp/c%20d\r\n"), (KDE_CUT, b"1")]);
    assert_eq!(files(&dolphin), Some((vec![p("/tmp/c d")], true)));
    let dolphin_copy = typed(&[(URI_LIST, b"file:///tmp/c\r\n"), (KDE_CUT, b"0")]);
    assert_eq!(files(&dolphin_copy), Some((vec![p("/tmp/c")], false)));
    let copied = typed(&[(GNOME, b"copy\nfile:///tmp/e\n")]);
    assert_eq!(files(&copied), Some((vec![p("/tmp/e")], false)));
    let empty_gnome = typed(&[(GNOME, b""), (URI_LIST, b"# comment\r\nfile:///tmp/f\r\n")]);
    assert_eq!(files(&empty_gnome), Some((vec![p("/tmp/f")], false)));
    assert_eq!(files(&typed(&[(TEXT, b"/tmp/x")])), None);
    let ours = payload(&[p("/srv/x")], true);
    assert_eq!(files(&ours), Some((vec![p("/srv/x")], true)));
}

fn fetch(conn: &XCBConnection, window: Window, clipboard: Atom, target: Atom) -> Option<Vec<u8>> {
    conn.convert_selection(window, clipboard, target, target, CURRENT_TIME).unwrap();
    conn.flush().unwrap();
    loop {
        if let Event::SelectionNotify(n) = conn.wait_for_event().unwrap() {
            if n.property == NONE {
                return None;
            }
            return Some(conn.get_property(true, window, n.property, AtomEnum::ANY, 0, u32::MAX).unwrap().reply().unwrap().value);
        }
    }
}

#[test]
fn an_x11_clipboard_owner_answers_every_format_until_it_is_replaced() {
    if std::env::var_os("DISPLAY").is_none() {
        return skip("no X server");
    }
    let (conn, screen) = XCBConnection::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let window = conn.generate_id().unwrap();
    conn.create_window(0, window, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
    own_selection("FLIT_TEST_CLIPBOARD", payload(&[p("/tmp/flit clip")], true)).unwrap();
    let atoms = intern(&conn, &["FLIT_TEST_CLIPBOARD", "TARGETS", GNOME, KDE_CUT, URI_LIST, "UTF8_STRING", "image/png"]).unwrap();
    let (clipboard, targets) = (atoms[0], atoms[1]);
    let listed: Vec<Atom> = fetch(&conn, window, clipboard, targets).unwrap().chunks(4).map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]])).collect();
    assert!(atoms[2..6].iter().all(|a| listed.contains(a)), "{listed:?}");
    assert_eq!(fetch(&conn, window, clipboard, atoms[2]).unwrap(), b"cut\nfile:///tmp/flit%20clip");
    assert_eq!(fetch(&conn, window, clipboard, atoms[3]).unwrap(), b"1");
    assert_eq!(fetch(&conn, window, clipboard, atoms[4]).unwrap(), b"file:///tmp/flit%20clip\r\n");
    assert_eq!(fetch(&conn, window, clipboard, atoms[5]).unwrap(), b"/tmp/flit clip");
    assert_eq!(fetch(&conn, window, clipboard, atoms[6]), None);
    own_selection("FLIT_TEST_CLIPBOARD", payload(&[p("/tmp/other")], false)).unwrap();
    assert_eq!(fetch(&conn, window, clipboard, atoms[2]).unwrap(), b"copy\nfile:///tmp/other");
    let names = x11_names();
    assert!(names.iter().any(|&(a, n)| a == atoms[2] && n == GNOME), "{names:?}");
}

#[test]
fn copied_images_are_offered_as_png_with_straight_alpha() {
    let image = Bitmap { width: 2, height: 1, rgba: vec![255, 0, 0, 255, 0, 64, 0, 128] };
    let bytes = png(&image).expect("png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!((info.width, info.height, info.color_type), (2, 1, png::ColorType::Rgba));
    assert_eq!(&buf[..8], &[255, 0, 0, 255, 0, 128, 0, 128]);
    assert!(png(&Bitmap { width: 2, height: 2, rgba: vec![0; 4] }).is_none());
    assert!(png(&Bitmap { width: 0, height: 0, rgba: Vec::new() }).is_none());
}

#[test]
fn only_plain_text_types_count_as_text_to_paste_into_a_field() {
    for mime in [TEXT, PLAIN, "text/plain;charset=UTF-8", "UTF8_STRING", "STRING", "TEXT"] {
        assert!(is_text(mime), "{mime}");
    }
    for mime in [GNOME, KDE_CUT, URI_LIST, PNG, MARKER, "text/html", "text/plainish", ""] {
        assert!(!is_text(mime), "{mime}");
    }
}

#[test]
fn the_x11_text_watch_follows_each_new_owner_of_the_selection() {
    if std::env::var_os("DISPLAY").is_none() {
        return skip("no X server");
    }
    let (tx, rx) = crossbeam_channel::unbounded();
    let selection = format!("FLIT_TEST_TEXT_{}", std::process::id());
    watch_x11_text(&selection, move |text| tx.send(text).unwrap()).unwrap();
    let wait = std::time::Duration::from_secs(5);
    assert_eq!(rx.recv_timeout(wait), Ok(false), "nobody owns a fresh selection");
    own_selection(&selection, payload(&[p("/tmp/a")], false)).unwrap();
    assert_eq!(rx.recv_timeout(wait), Ok(true), "copied files come with their paths as text");
    own_selection(&selection, vec![(PNG.to_owned(), vec![1, 2, 3])]).unwrap();
    assert_eq!(rx.recv_timeout(wait), Ok(false), "a picture alone is no text for a field");
    own_selection(&selection, vec![(TEXT.to_owned(), b"hello".to_vec())]).unwrap();
    assert_eq!(rx.recv_timeout(wait), Ok(true));
}

#[test]
fn large_clipboard_data_goes_in_chunks_and_ends_with_an_empty_one() {
    let mut c = Chunks::new(5);
    let got: Vec<Range<usize>> = std::iter::from_fn(|| c.next_range(2)).collect();
    assert_eq!(got, [0..2, 2..4, 4..5, 5..5]);
    let mut empty = Chunks::new(0);
    assert_eq!((empty.next_range(4), empty.next_range(4)), (Some(0..0), None));
    assert!(needs_incr(4 << 20, 16 << 20), "a big picture is sent incrementally");
    assert!(needs_incr(1000, 900), "anything above the request limit is too");
    assert!(!needs_incr(1000, 16 << 20), "small data still goes in one piece");
}

#[test]
fn a_released_x11_clipboard_is_empty_but_another_owner_keeps_it() {
    if std::env::var_os("DISPLAY").is_none() {
        return skip("no X server");
    }
    let (conn, _) = XCBConnection::connect(None).unwrap();
    let name = format!("FLIT_TEST_RELEASE_{}", std::process::id());
    let selection = intern(&conn, &[&name]).unwrap()[0];
    let owner = || conn.get_selection_owner(selection).unwrap().reply().unwrap().owner;
    let first = own_selection(&name, payload(&[p("/tmp/a")], true)).unwrap();
    assert_eq!(owner(), first.window);
    let connection = first.conn.clone();
    first.release().unwrap();
    assert_eq!(owner(), NONE);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while connection.strong_count() > 0 {
        assert!(std::time::Instant::now() < deadline, "a released owner closes its connection");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let second = own_selection(&name, payload(&[p("/tmp/b")], true)).unwrap();
    let other = own_selection(&name, vec![(PNG.to_owned(), vec![1])]).unwrap();
    second.release().unwrap();
    assert_eq!(owner(), other.window);
}

#[test]
fn moved_files_do_not_take_away_a_picture_whose_owner_got_the_same_window_id() {
    if std::env::var_os("DISPLAY").is_none() {
        return skip("no X server");
    }
    let (conn, _) = XCBConnection::connect(None).unwrap();
    let name = format!("FLIT_TEST_REUSED_{}", std::process::id());
    let selection = intern(&conn, &[&name]).unwrap()[0];
    let files = own_selection(&name, payload(&[p("/tmp/a")], true)).unwrap();
    let picture = || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        own_selection(&name, vec![(PNG.to_owned(), vec![1])]).unwrap().window
    };
    let Some(reused) = (0..100).map(|_| picture()).find(|&window| window == files.window) else { return skip("another client took the place of the first owner") };
    files.release().unwrap();
    assert_eq!(conn.get_selection_owner(selection).unwrap().reply().unwrap().owner, reused);
}
