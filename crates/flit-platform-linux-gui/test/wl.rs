use super::*;
use crate::skip::skip;

fn test_compositor() -> Option<Connection> {
    let socket = std::env::var_os("FLIT_TEST_WAYLAND_DISPLAY").filter(|path| !path.is_empty())?;
    Some(Connection::from_socket(std::os::unix::net::UnixStream::connect(socket).unwrap()).unwrap())
}

#[test]
fn a_shared_display_binds_activation_and_clipboard_but_needs_an_input_serial() {
    let Some(own) = test_compositor() else { return skip("no FLIT_TEST_WAYLAND_DISPLAY with a private compositor") };
    let mut wl = Wl::connect(own.backend().display_ptr().cast()).expect("the shared display answers");
    assert!(wl.manager.is_some(), "every desktop compositor has a data device manager");
    wl.pump();
    let payload = Arc::new(crate::clipboard::payload(&[flit_core::FsPath::parse("/tmp/x").unwrap()], true));
    if wl.state.input.is_none() {
        assert!(!wl.set_selection(payload), "a selection without an input serial is refused up front");
    }
    assert!(Wl::connect(std::ptr::null_mut()).is_none());
}

#[test]
fn copying_twice_releases_the_clipboard_devices_and_keeps_the_connection() {
    let Some(own) = test_compositor() else { return skip("no FLIT_TEST_WAYLAND_DISPLAY with a private compositor") };
    let mut wl = Wl::connect(own.backend().display_ptr().cast()).expect("the shared display answers");
    let (seat, ..) = wl.state.seats.first().expect("the test compositor has a seat");
    wl.state.input = Some((seat.clone(), 1));
    for _ in 0..2 {
        let payload = Arc::new(crate::clipboard::payload(&[flit_core::FsPath::parse("/tmp/x").unwrap()], false));
        assert!(wl.set_selection(payload));
        assert!(wl.queue.roundtrip(&mut wl.state).is_ok(), "the compositor keeps talking to Flit after a copy");
    }
}

#[test]
fn a_lost_display_connection_is_named_as_such_in_the_log() {
    let e = crate::window::loop_failure(winit::error::EventLoopError::ExitFailure(1));
    let text = e.to_string();
    assert!(text.contains("display server"), "{text}");
    assert!(!text.contains("Exit Failure"), "{text}");
}

#[test]
fn only_the_xdg_decoration_global_means_the_compositor_can_draw_frames() {
    let kwin = ["wl_compositor", "xdg_wm_base", "zxdg_decoration_manager_v1", "org_kde_kwin_server_decoration_manager"];
    let mutter = ["wl_compositor", "xdg_wm_base", "gtk_shell1", "xdg_activation_v1"];
    assert!(offers_server_decorations(kwin));
    assert!(!offers_server_decorations(mutter));
    assert!(!offers_server_decorations(["org_kde_kwin_server_decoration_manager"]), "winit asks only through xdg-decoration");
}

#[test]
fn a_long_file_list_reaches_a_slow_reader_that_opened_a_non_blocking_pipe() {
    use std::io::Read;
    use std::os::fd::FromRawFd;
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) }, 0);
    let [mut reader, writer] = fds.map(|fd| unsafe { std::fs::File::from_raw_fd(fd) });
    let bytes: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let expected = bytes.clone();
    let sender = std::thread::spawn(move || send(writer.into(), &bytes));
    std::thread::sleep(std::time::Duration::from_millis(50));
    let mut got = Vec::new();
    let mut piece = [0; 4096];
    loop {
        match reader.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&piece[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(std::time::Duration::from_millis(1)),
            Err(e) => panic!("{e}"),
        }
    }
    sender.join().unwrap().unwrap();
    assert!(got == expected, "{} of {} bytes arrived", got.len(), expected.len());
}

#[test]
fn a_keyboard_that_comes_back_to_the_seat_is_bound_again() {
    let mut device = None;
    let lost: Vec<Option<usize>> = [false, true, true, false, false, true].into_iter().enumerate().map(|(n, present)| follow(present, &mut device, || n)).collect();
    assert_eq!((lost, device), (vec![None, None, None, Some(1), None, None], Some(5)));
}

#[test]
fn moved_files_leave_the_clipboard_and_a_copied_picture_stays() {
    let Some(own) = test_compositor() else { return skip("no FLIT_TEST_WAYLAND_DISPLAY with a private compositor") };
    let mut wl = Wl::connect(own.backend().display_ptr().cast()).expect("the shared display answers");
    let seat = wl.state.seats.first().expect("the test compositor has a seat").0.clone();
    let files = Arc::new(crate::clipboard::payload(&[flit_core::FsPath::parse("/tmp/x").unwrap()], true));
    let picture = Arc::new(vec![(crate::clipboard::PNG.to_owned(), vec![1])]);
    for (serial, payload, left) in [(1, files, 0), (2, picture, 1)] {
        wl.state.input = Some((seat.clone(), serial));
        assert!(wl.set_selection(payload));
        assert_eq!(wl.state.sources.len(), 1);
        wl.release_files();
        assert_eq!(wl.state.sources.len(), left);
        assert!(wl.queue.roundtrip(&mut wl.state).is_ok());
    }
}
