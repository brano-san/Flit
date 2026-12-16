use super::*;

#[test]
fn events_are_taken_per_window() {
    let first = listen(-7);
    let second = listen(-8);
    post(first, HostEvent::Ready { gen: 1, ms: 2 });
    post(second, HostEvent::Ready { gen: 3, ms: 4 });
    post(listen(-7), HostEvent::Failed { gen: 5, message: "x".into() });
    assert_eq!(take(HWND(-7isize as _)), [HostEvent::Ready { gen: 1, ms: 2 }, HostEvent::Failed { gen: 5, message: "x".into() }]);
    assert_eq!(take(HWND(-8isize as _)), [HostEvent::Ready { gen: 3, ms: 4 }]);
    assert!(take(HWND(-7isize as _)).is_empty());
    forget(HWND(-7isize as _));
    forget(HWND(-8isize as _));
}

#[test]
fn forgetting_a_window_drops_its_undelivered_events() {
    let first = listen(-9);
    post(first, HostEvent::Ready { gen: 1, ms: 2 });
    forget(HWND(-9isize as _));
    for gen in 2..=65 {
        post(first, HostEvent::Released { gen });
    }
    assert_eq!(take(HWND(-9isize as _)).len(), 0);
    post(listen(-9), HostEvent::Ready { gen: 66, ms: 1 });
    assert_eq!(take(HWND(-9isize as _)), [HostEvent::Ready { gen: 66, ms: 1 }]);
    forget(HWND(-9isize as _));
}

#[test]
fn delayed_release_cannot_reach_a_reused_window_handle() {
    let hwnd = HWND(-10isize as _);
    let path = FsPath::parse(r"C:\docs\one.pdf").unwrap();
    let first = listen(-10);
    let session = Session { host: HWND::default(), gen: 1, path: path.clone(), handler: None, media: None, shown: (0.0, 0.0, false) };
    SESSIONS.with(|sessions| sessions.borrow_mut().insert(first, session));
    forget(hwnd);
    post(listen(-10), HostEvent::Ready { gen: 1, ms: 1 });
    released(&[path], 0);
    assert_eq!(take(hwnd), [HostEvent::Ready { gen: 1, ms: 1 }]);
    forget(hwnd);
}

#[test]
fn deleting_renaming_or_moving_releases_the_previewed_file_and_copying_does_not() {
    let p = |s: &str| FsPath::parse(s).unwrap();
    assert_eq!(releasing(&FileOp::Delete(vec![p(r"C:\a\f.pdf")])), [p(r"C:\a\f.pdf")]);
    assert_eq!(releasing(&FileOp::Rename { item: p(r"C:\a\f.pdf"), name: b"g.pdf".to_vec() }), [p(r"C:\a\f.pdf")]);
    assert_eq!(releasing(&FileOp::MoveTo(vec![(p(r"C:\a\f.pdf"), p(r"D:\f.pdf"))])), [p(r"C:\a\f.pdf")]);
    assert!(releasing(&FileOp::Copy { items: vec![p(r"C:\a\f.pdf")], dest: p(r"D:\") }).is_empty(), "a copy only reads, so the preview stays");
    assert!(touches(&[p(r"C:\a\f.pdf")], &p(r"c:\A\F.PDF")));
    assert!(touches(&[p(r"C:\a")], &p(r"C:\a\sub\f.pdf")), "a folder that goes away takes the preview inside it");
    assert!(touches(&[p(r"C:\")], &p(r"C:\a\f.pdf")));
    assert!(!touches(&[p(r"C:\a\f")], &p(r"C:\a\f.pdf")) && !touches(&[p(r"C:\a\b")], &p(r"C:\a\bc\f.pdf")), "a name that only starts the same is left alone");
}

#[test]
fn video_uses_the_available_device_and_retries_unsupported_devices_in_the_window() {
    let unsupported = windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL);
    let render = |device: Option<&u8>| Ok(device.copied());
    assert_eq!(video_or_legacy(Ok(7), render).unwrap(), Some(7));
    assert_eq!(video_or_legacy(Err(unsupported.clone()), render).unwrap(), None);
    let mut attempts = Vec::new();
    video_or_legacy(Ok(7), |device| {
        attempts.push(device.copied());
        if device.is_some() {
            Err(unsupported.clone())
        } else {
            Ok(())
        }
    })
    .unwrap();
    assert_eq!(attempts, [Some(7), None]);
}

#[test]
fn a_handler_counts_as_hung_only_after_staying_silent_for_the_whole_limit() {
    let limit = Duration::from_secs(5);
    let start = Instant::now();
    let mut since = None;
    assert!(!overdue(&mut since, true, start, limit));
    assert!(!overdue(&mut since, true, start + Duration::from_secs(4), limit));
    assert!(!overdue(&mut since, false, start + Duration::from_millis(4500), limit), "one answer starts the count again");
    assert!(since.is_none());
    assert!(!overdue(&mut since, true, start + Duration::from_secs(6), limit));
    assert!(overdue(&mut since, true, start + Duration::from_secs(11), limit));
}

fn foreign_child(stage: isize, pumping: bool, hold: Duration) -> (std::thread::JoinHandle<()>, std::sync::mpsc::Receiver<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || unsafe {
        let child = CreateWindowExW(WS_EX_NOPARENTNOTIFY, w!("STATIC"), PCWSTR::null(), WS_CHILD, 0, 0, 10, 10, Some(HWND(stage as _)), None, None, None).unwrap();
        let _ = tx.send(());
        let start = Instant::now();
        let mut msg = MSG::default();
        while start.elapsed() < hold {
            if pumping {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(5));
            } else {
                std::thread::sleep(hold);
            }
        }
        let _ = DestroyWindow(child);
    });
    (thread, rx)
}

#[test]
fn a_staged_window_that_never_answers_is_kept_out_and_an_answering_one_is_let_in() {
    unsafe {
        let stage = stage_window(&RECT { left: 0, top: 0, right: 100, bottom: 100 }, 0).unwrap();
        assert!(settled(stage, Duration::from_millis(100)), "a handler without a window has nothing to wait for");
        let (thread, ready) = foreign_child(stage.0 as isize, true, Duration::from_secs(2));
        pump_until(|| ready.try_recv().is_ok());
        assert_eq!(children(stage).len(), 1);
        let start = Instant::now();
        assert!(settled(stage, Duration::from_secs(1)));
        assert!(start.elapsed() < Duration::from_millis(500));
        pump_until(|| thread.is_finished());
        thread.join().unwrap();
        let (thread, ready) = foreign_child(stage.0 as isize, false, Duration::from_secs(2));
        pump_until(|| ready.try_recv().is_ok());
        let start = Instant::now();
        assert!(!settled(stage, Duration::from_millis(800)), "a window whose thread stopped pumping holds the preview back");
        assert!(start.elapsed() >= Duration::from_millis(800));
        assert_eq!(silent_owners(stage), Vec::<u32>::new(), "Flit's own windows are never reported as a foreign handler");
        pump_until(|| thread.is_finished());
        thread.join().unwrap();
        assert!(children(stage).is_empty());
        let _ = DestroyWindow(stage);
    }
}

unsafe fn pump_until(done: impl Fn() -> bool) {
    let mut msg = MSG::default();
    while !done() {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

unsafe fn descendants(parent: HWND) -> Vec<HWND> {
    children(parent).into_iter().flat_map(|c| std::iter::once(c).chain(descendants(c))).collect()
}

unsafe fn inside(window: HWND, pane: HWND) -> bool {
    let (mut w, mut p) = (RECT::default(), RECT::default());
    let _ = GetWindowRect(window, &mut w);
    let _ = GetWindowRect(pane, &mut p);
    w.left < w.right && w.top < w.bottom && w.left >= p.left && w.top >= p.top && w.right <= p.right && w.bottom <= p.bottom
}

#[test]
#[ignore = "needs a desktop and FLIT_HANDLER_FILE, optionally FLIT_HUNG_HANDLER_FILE, with their shell preview handlers installed"]
fn installed_handlers_open_or_are_kept_out() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let _ = CoEnableCallCancellation(None);
        let top = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("flit preview test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 900, 700, None, None, None, None).unwrap();
        let (host, _) = host_window(top, 0xffffff).unwrap();
        place(host, Some(Rect { x: 0.0, y: 0.0, w: 880.0, h: 660.0 }));
        let clsid_of = |file: &str| crate::preview::handler(file.rsplit('.').next().unwrap().as_bytes());
        if let Ok(file) = std::env::var("FLIT_HANDLER_FILE") {
            let clsid = clsid_of(&file).unwrap();
            let start = Instant::now();
            let opened = open_handler(&clsid, &FsPath::parse(&file).unwrap(), host, 0xffffff);
            let Ok(h) = opened else { panic!("{} did not open", crate::prevguard::name(&clsid)) };
            eprintln!("{} opened in {:?}", crate::prevguard::name(&clsid), start.elapsed());
            assert!(!children(host).is_empty() && children(h.stage).is_empty(), "the preview moved out of the stage into the pane");
            assert!(children(host).into_iter().all(|c| answers(c, 1000)));
            let shown = descendants(host).into_iter().filter(|&w| IsWindowVisible(w).as_bool()).collect::<Vec<_>>();
            assert!(!shown.is_empty() && shown.iter().all(|&w| inside(w, host)), "every visible window of the preview lies within the pane");
            close(Session { host, gen: 1, path: FsPath::parse(&file).unwrap(), handler: Some(h), media: None, shown: (0.0, 0.0, false) });
            assert!(!crate::prevguard::blocked(&clsid));
        }
        if let Ok(file) = std::env::var("FLIT_HUNG_HANDLER_FILE") {
            let clsid = clsid_of(&file).unwrap();
            let start = Instant::now();
            let opened = open_handler(&clsid, &FsPath::parse(&file).unwrap(), host, 0xffffff);
            eprintln!("{} gave up after {:?}", crate::prevguard::name(&clsid), start.elapsed());
            assert!(matches!(opened, Err(OpenError::Silent)));
            assert!(children(host).is_empty(), "the silent window never entered Flit's window");
            assert!(crate::prevguard::blocked(&clsid));
            assert_eq!(clsid_of(&file), None, "the next preview of such a file skips the handler");
            let _ = std::fs::remove_file(crate::prevguard::store().unwrap());
        }
    }
}
