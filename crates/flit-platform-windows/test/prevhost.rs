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

#[implement(IPreviewHandler)]
struct TestPreview;

impl windows::Win32::UI::Shell::IPreviewHandler_Impl for TestPreview_Impl {
    fn SetWindow(&self, _: HWND, _: *const RECT) -> windows_core::Result<()> {
        Ok(())
    }
    fn SetRect(&self, _: *const RECT) -> windows_core::Result<()> {
        Ok(())
    }
    fn DoPreview(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn Unload(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn SetFocus(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn QueryFocus(&self) -> windows_core::Result<HWND> {
        Ok(HWND::default())
    }
    fn TranslateAccelerator(&self, _: *const MSG) -> windows_core::Result<()> {
        Ok(())
    }
}

#[test]
fn delayed_release_cannot_reach_a_reused_window_handle() {
    let hwnd = HWND(-10isize as _);
    let path = FsPath::parse(r"C:\docs\one.pdf").unwrap();
    let first = listen(-10);
    let session = Session { host: HWND::default(), gen: 1, path: path.clone(), bg: 0, content: Content::Handler(Handler { preview: TestPreview.into(), stage: HWND::default(), clsid: String::new() }), shown: (0.0, 0.0, false) };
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
    let backup = flit_core::provider::DedupBackup { target: p(r"C:\a\b.pdf"), trash: p(r"C:\bin\b.pdf"), linked: flit_core::tags::FileKey { volume: 1, id: 1 }, saved: flit_core::tags::FileKey { volume: 1, id: 2 } };
    let linked = [p(r"C:\a\f.pdf"), p(r"C:\a\b.pdf")];
    assert_eq!(releasing(&FileOp::Dedup { keep: linked[0].clone(), candidates: vec![linked[1].clone()], backups: Vec::new() }), linked, "hard links are one file, so a preview of either name holds it");
    assert_eq!(releasing(&FileOp::RestoreDedup { keep: linked[0].clone(), backups: vec![backup] }), linked);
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

#[test]
fn a_handler_is_opened_again_only_when_it_comes_back_after_staying_out_of_sight_for_the_whole_limit() {
    let limit = Duration::from_secs(10);
    let start = Instant::now();
    let mut since = None;
    assert!(!reopen_due(&mut since, false, start, limit), "a preview that never left stays as it is");
    assert!(!reopen_due(&mut since, true, start, limit));
    assert!(!reopen_due(&mut since, true, start + Duration::from_secs(30), limit), "nothing happens while it is still out of sight");
    assert!(reopen_due(&mut since, false, start + Duration::from_secs(31), limit));
    assert!(since.is_none() && !reopen_due(&mut since, false, start + Duration::from_secs(32), limit), "it is opened again once");
    assert!(!reopen_due(&mut since, true, start + Duration::from_secs(40), limit));
    assert!(!reopen_due(&mut since, false, start + Duration::from_secs(45), limit), "a short absence keeps the preview");
}

#[test]
fn the_preview_is_out_of_sight_only_when_windows_above_cover_all_of_it() {
    let r = |left, top, right, bottom| RECT { left, top, right, bottom };
    let pane = r(100, 100, 500, 400);
    assert!(uncovered(pane, &[]));
    assert!(!uncovered(pane, &[r(0, 0, 1920, 1080)]));
    assert!(uncovered(pane, &[r(0, 0, 499, 1080)]), "a strip left open keeps it in sight");
    assert!(!uncovered(pane, &[r(0, 0, 300, 1080), r(300, 0, 1920, 250), r(250, 250, 600, 400)]), "several windows together can hide it");
    assert!(uncovered(pane, &[r(0, 0, 300, 1080), r(300, 0, 1920, 250), r(260, 250, 600, 399)]));
    assert!(uncovered(pane, &[r(600, 0, 900, 900), r(0, 500, 900, 900)]), "windows beside it hide nothing");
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

unsafe fn screen_colours(window: HWND) -> usize {
    screen_colours_in(window_rect(window))
}

unsafe fn screen_colours_in(rc: RECT) -> usize {
    use windows::Win32::Graphics::Gdi::*;
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    let screen = GetDC(None);
    let mem = CreateCompatibleDC(Some(screen));
    let bitmap = CreateCompatibleBitmap(screen, w, h);
    let old = SelectObject(mem, HGDIOBJ(bitmap.0));
    let _ = BitBlt(mem, 0, 0, w, h, Some(screen), rc.left, rc.top, SRCCOPY);
    SelectObject(mem, old);
    let mut info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
    let mut bits = vec![0u8; (w * h * 4) as usize];
    GetDIBits(screen, bitmap, 0, h as u32, Some(bits.as_mut_ptr() as _), &mut info, DIB_RGB_COLORS);
    let _ = DeleteObject(HGDIOBJ(bitmap.0));
    let _ = DeleteDC(mem);
    ReleaseDC(None, screen);
    bits.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect::<std::collections::HashSet<_>>().len()
}

#[test]
fn the_hole_is_cut_in_the_preview_window_own_coordinates_and_kept_inside_it() {
    let placed = Rect::new(100.0, 50.0, 600.0, 400.0);
    let hole = hole_in(placed, Rect::new(480.5, 40.0, 300.0, 200.2)).unwrap();
    assert_eq!((hole.left, hole.top, hole.right, hole.bottom), (380, 0, 600, 191));
    assert!(hole_in(placed, Rect::new(0.0, 0.0, 90.0, 900.0)).is_none(), "a card beside the preview cuts nothing");
}

#[test]
#[ignore = "needs a desktop and FLIT_HOLE_FILE, a video or a file with a shell preview handler"]
fn the_card_hole_shows_what_lies_behind_the_preview() {
    unsafe {
        crate::com_sta();
        let file = std::env::var("FLIT_HOLE_FILE").unwrap();
        let path = FsPath::parse(&file).unwrap();
        let ext = file.rsplit('.').next().unwrap().to_ascii_lowercase();
        let what = if ext == "mp4" { Hosted::Media { video: true } } else { Hosted::Handler(crate::preview::handler(ext.as_bytes()).unwrap()) };
        let top = CreateWindowExW(WS_EX_TOPMOST, w!("STATIC"), w!("flit preview test"), WS_POPUP | WS_VISIBLE, 0, 0, 640, 480, None, None, None, None).unwrap();
        let (host, parent) = host_window(top, 0xffffff).unwrap();
        let placed = Rect::new(0.0, 0.0, 640.0, 480.0);
        place(host, Some(placed));
        let wait = |ms: u64| {
            pump_until({
                let start = Instant::now();
                move || start.elapsed() >= Duration::from_millis(ms)
            })
        };
        show(parent, host, 1, what, &path, 0.0, 0xffffff);
        SESSIONS.with(|s| {
            if let Some(Session { content: Content::Media(player), .. }) = s.borrow_mut().get_mut(&parent) {
                player.command(MediaCmd::Play);
            }
        });
        wait(2500);
        let card = RECT { left: 380, top: 40, right: 600, bottom: 400 };
        let before = screen_colours_in(card);
        cut(host, |c| c.hole = Some(Rect::new(380.0, 40.0, 220.0, 360.0)));
        wait(800);
        let (under, beside) = (screen_colours_in(card), screen_colours_in(RECT { left: 20, top: 40, right: 360, bottom: 400 }));
        eprintln!("{file}: card area {before} colours before the hole, {under} after, {beside} beside it");
        assert!(before > 8 && beside > 8, "the preview draws there");
        assert!(under <= 2, "the hole shows the window behind the preview");
        cut(host, |c| c.hole = None);
        wait(800);
        assert!(screen_colours_in(card) > 8, "closing the card shows the whole preview again");
        if let Some(s) = SESSIONS.with(|s| s.borrow_mut().remove(&parent)) {
            close(s);
        }
        forget(top);
    }
}

#[test]
#[ignore = "needs a desktop, about a minute and FLIT_HIDDEN_HANDLER_FILE with its shell preview handler installed"]
fn a_preview_kept_out_of_sight_comes_back_whole() {
    unsafe {
        crate::com_sta();
        let file = std::env::var("FLIT_HIDDEN_HANDLER_FILE").unwrap();
        let path = FsPath::parse(&file).unwrap();
        let clsid = crate::preview::handler(file.rsplit('.').next().unwrap().as_bytes()).unwrap();
        let top = CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!("flit preview test"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 620, 480, None, None, None, None).unwrap();
        let (host, parent) = host_window(top, 0xffffff).unwrap();
        place(host, Some(Rect { x: 0.0, y: 0.0, w: 600.0, h: 440.0 }));
        let wait = |ms: u64| {
            pump_until({
                let start = Instant::now();
                move || start.elapsed() >= Duration::from_millis(ms)
            })
        };
        show(parent, host, 1, Hosted::Handler(clsid.clone()), &path, 1.0, 0xffffff);
        wait(2000);
        let before = screen_colours(host);
        assert!(reopens(Instant::now()).is_empty());
        let cover = CreateWindowExW(WS_EX_TOPMOST, w!("STATIC"), w!("cover"), WS_POPUP | WS_VISIBLE, -50, -50, 800, 700, None, None, None, None).unwrap();
        let hidden = Instant::now();
        while hidden.elapsed() < Duration::from_secs(40) {
            wait(250);
            assert!(reopens(Instant::now()).is_empty(), "nothing is opened again while the preview is covered");
        }
        let _ = DestroyWindow(cover);
        let back = Instant::now();
        let due = loop {
            wait(250);
            let due = reopens(Instant::now());
            if !due.is_empty() || back.elapsed() > Duration::from_secs(2) {
                break due;
            }
        };
        assert!(due == [(parent, 1)], "the preview is opened again once it is back in sight");
        reopen(parent, 1);
        wait(2000);
        let after = screen_colours(host);
        eprintln!("{} shown with {before} colours, {after} after it came back", crate::prevguard::name(&clsid));
        assert!(after * 4 >= before * 3, "the preview is drawn again after it was out of sight");
        if let Some(s) = SESSIONS.with(|s| s.borrow_mut().remove(&parent)) {
            close(s);
        }
        forget(top);
    }
}

#[test]
#[ignore = "needs a desktop and FLIT_HANDLER_FILE, optionally FLIT_HUNG_HANDLER_FILE, with their shell preview handlers installed"]
fn installed_handlers_open_or_are_kept_out() {
    unsafe {
        crate::com_sta();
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
            close(Session { host, gen: 1, path: FsPath::parse(&file).unwrap(), bg: 0xffffff, content: Content::Handler(h), shown: (0.0, 0.0, false) });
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

#[test]
fn a_handler_call_wakes_the_idle_watchdog() {
    let (tx, rx) = std::sync::mpsc::channel();
    let idle = std::thread::spawn(move || {
        let ours = WATCHDOG.set(std::thread::current()).is_ok();
        let _ = tx.send(ours);
        wait_for_work();
        let _ = tx.send(ours);
    });
    assert_eq!(rx.recv(), Ok(true), "no other test may start the preview worker");
    std::thread::sleep(Duration::from_millis(50));
    let woken = calling(|| {
        assert!(watching());
        Ok(rx.recv_timeout(Duration::from_secs(10)))
    });
    assert_eq!(woken.unwrap(), Ok(true));
    idle.join().unwrap();
}
