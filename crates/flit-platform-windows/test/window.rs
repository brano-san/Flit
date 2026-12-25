use super::*;

#[test]
fn ime_cursor_positions_become_byte_offsets() {
    let units: Vec<u16> = "a日😀b".encode_utf16().collect();
    assert_eq!(preedit_from_utf16(&units, 0), Preedit::new("a日😀b".into(), Some(0)));
    assert_eq!(preedit_from_utf16(&units, 2).cursor, Some("a日".len()));
    assert_eq!(preedit_from_utf16(&units, 4).cursor, Some("a日😀".len()));
    assert_eq!(preedit_from_utf16(&units, 5).cursor, Some("a日😀b".len()));
    assert_eq!(preedit_from_utf16(&units, -1).cursor, None);
    assert_eq!(preedit_from_utf16(&units, 9).cursor, None);
    assert_eq!(preedit_from_utf16(&units, 3).cursor, None, "a cursor between surrogates is not a character boundary");
}

#[test]
fn wheel_and_double_click_changes_reread_the_mouse_settings() {
    assert!(mouse_setting(WPARAM(SPI_SETWHEELSCROLLLINES.0 as usize)));
    assert!(mouse_setting(WPARAM(SPI_SETDOUBLECLICKTIME.0 as usize)));
    assert!(!mouse_setting(WPARAM(SPI_SETHIGHCONTRAST.0 as usize)));
    assert!(!mouse_setting(WPARAM(SPI_SETCLIENTAREAANIMATION.0 as usize)));
    assert!(!mouse_setting(WPARAM(0)), "a bare broadcast keeps the values Flit already has");
    assert_eq!(crate::wheel_lines(), <crate::Windows as flit_platform::WindowPlatform>::wheel_lines());
    assert_eq!(crate::double_click_time(), <crate::Windows as flit_platform::WindowPlatform>::double_click_time());
}
#[test]
fn a_window_rect_larger_than_its_monitor_is_cut_down_to_it() {
    let r = |left, top, right, bottom| RECT { left, top, right, bottom };
    let work = r(1920, 0, 5760, 2112);
    assert_eq!(fit_rect(r(1000, -50, 9000, 2500), work), r(1920, 0, 5760, 2112), "a window spread over every monitor shrinks to the one it is on");
    assert_eq!(fit_rect(r(2000, 100, 3100, 820), work), r(2000, 100, 3100, 820), "a window that fits stays where it is");
    assert_eq!(fit_rect(r(5000, 1800, 6100, 2520), work), r(4660, 1392, 5760, 2112), "a window hanging over the edge is pulled back in whole");
    assert_eq!(fit_rect(r(0, 0, 100, 100), r(0, 0, 0, 0)), r(0, 0, 0, 0));
}

#[derive(Default)]
struct HubHandler {
    quit: bool,
    saved: bool,
    idle_waker: Option<Win32Waker>,
    wakes: usize,
    frames: usize,
    on_redraw: Option<Box<dyn FnMut(WindowId)>>,
}

impl WindowHandler<Win32> for HubHandler {
    fn created(&mut self, _: &Win32Window) {}
    fn event(&mut self, _: &Win32Window, _: Event) {}
    fn hit_test(&mut self, _: &Win32Window, _: f32, _: f32) -> HitArea {
        HitArea::Client
    }
    fn redraw(&mut self, window: &Win32Window) {
        self.frames += 1;
        if let Some(on_redraw) = &mut self.on_redraw {
            on_redraw(window.id());
        }
    }
    fn woken(&mut self, _: &Win32Window) {
        self.wakes += 1;
    }
    fn destroyed(&mut self, _: &Win32Window) {}
    fn idle(&mut self) -> flit_platform::Idle {
        if let Some(waker) = &self.idle_waker {
            assert!(!waker.pending.load(Ordering::Acquire), "the first pump must acknowledge the early wake");
            waker.wake();
            waker.wake();
            let mut msg = MSG::default();
            let hwnd = Some(HWND(waker.hwnd as _));
            unsafe {
                assert!(PeekMessageW(&mut msg, hwnd, WM_WAKE, WM_WAKE, PM_REMOVE).as_bool(), "the next wake must reach the running hub");
                DispatchMessageW(&msg);
                assert!(!PeekMessageW(&mut msg, hwnd, WM_WAKE, WM_WAKE, PM_REMOVE).as_bool());
            }
        }
        flit_platform::Idle::Exit
    }
    fn session_ending_without_windows(&mut self) {
        self.saved = true;
    }
    fn quit(&mut self) {
        self.quit = true;
    }
    fn drag(&mut self, _: &Win32Window, _: DragEvent) -> DropReply {
        DropReply::default()
    }
}

#[test]
fn a_nested_message_loop_before_run_does_not_block_later_wakes() {
    use std::os::windows::process::CommandExt;
    const CHILD: &str = "FLIT_TEST_EARLY_WAKE";
    if std::env::var_os(CHILD).is_none() {
        let output =
            std::process::Command::new(std::env::current_exe().unwrap()).creation_flags(0x0800_0000).args(["--exact", "window::tests::a_nested_message_loop_before_run_does_not_block_later_wakes", "--nocapture", "--test-threads=1"]).env(CHILD, "1").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    for dispatch_early in [false, true] {
        let ws = Win32::new().unwrap();
        let worker = ws.waker();
        std::thread::spawn(move || worker.wake()).join().unwrap();
        if dispatch_early {
            let mut msg = MSG::default();
            unsafe {
                assert!(PeekMessageW(&mut msg, Some(ws.hub), WM_WAKE, WM_WAKE, PM_REMOVE).as_bool());
                DispatchMessageW(&msg);
            }
        }
        let waker = ws.waker();
        assert!(waker.pending.load(Ordering::Acquire));
        let worker = waker.clone();
        std::thread::spawn(move || worker.wake()).join().unwrap();
        ws.run(None, None, HubHandler { idle_waker: Some(waker.clone()), ..Default::default() }).unwrap();
        assert!(!waker.pending.load(Ordering::Acquire));
    }
}

#[test]
fn the_hidden_hub_consumes_close_and_dispatches_graceful_quit() {
    let hub = test_hub();
    let ctx = &hub as *const Shared<HubHandler> as *const ();
    assert!(!unsafe { hub_dispatch::<HubHandler>(ctx, WM_NULL, WPARAM(0), LPARAM(0)) });
    assert!(unsafe { hub_dispatch::<HubHandler>(ctx, WM_CLOSE, WPARAM(0), LPARAM(0)) });
    assert!(hub.handler.borrow().quit);
}

#[test]
fn the_windowless_hub_saves_on_confirmed_end_session_before_returning() {
    let hub = test_hub();
    let ctx = &hub as *const Shared<HubHandler> as *const ();
    assert!(!unsafe { hub_dispatch::<HubHandler>(ctx, WM_ENDSESSION, WPARAM(0), LPARAM(0)) });
    assert!(!hub.handler.borrow().saved);
    assert!(unsafe { hub_dispatch::<HubHandler>(ctx, WM_ENDSESSION, WPARAM(1), LPARAM(0)) });
    assert!(hub.handler.borrow().saved);
}

fn test_hub() -> Shared<HubHandler> {
    Shared {
        class: Default::default(),
        handler: RefCell::default(),
        opens: Rc::default(),
        nodes: RefCell::default(),
        dead: RefCell::default(),
        woken: Cell::new(false),
        quit_requested: Cell::new(false),
        next_id: Cell::new(1),
        hinst: HINSTANCE::default(),
        hub: HWND::default(),
        wake_pending: Arc::default(),
        tray: None,
    }
}

#[path = "../../../tools/measure/allocations.rs"]
mod allocations;

fn add_window(hub: &Shared<HubHandler>, id: WindowId) {
    let node = Rc::new(Node { window: Win32Window::new(id, hub.hub, hub.opens.clone()), queue: RefCell::default(), ready: Cell::new(true), shared: hub });
    Rc::make_mut(&mut hub.nodes.borrow_mut()).push(node);
}

#[test]
fn nested_window_changes_leave_the_dispatch_snapshot_intact() {
    let hub = test_hub();
    add_window(&hub, 1);
    add_window(&hub, 2);
    let before = hub.nodes();
    let handler = hub.handler.borrow_mut();
    hub.destroyed(HWND::default());
    add_window(&hub, 3);
    assert_eq!(hub.dead.borrow().len(), 1);
    drop(handler);
    hub.flush();
    assert!(hub.dead.borrow().is_empty());
    let ids = |nodes: &WindowNodes<HubHandler>| nodes.iter().map(|n| n.window.id()).collect::<Vec<_>>();
    assert_eq!(ids(&before), [1, 2]);
    assert_eq!(ids(&hub.nodes()), [2, 3]);
}

#[test]
fn frame_waits_follow_the_window_across_an_unpaced_gap_and_close() {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};

    let event = |signaled: bool| unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, false, signaled, PCWSTR::null()).unwrap().0) };
    let first = event(false);
    let last = event(true);
    let hub = Rc::new(test_hub());
    for id in 1..=3 {
        add_window(&hub, id);
    }
    hub.nodes.borrow()[0].window.sync.waitable.set(HANDLE(first.as_raw_handle()));
    hub.nodes.borrow()[2].window.sync.waitable.set(HANDLE(last.as_raw_handle()));

    let weak = Rc::downgrade(&hub);
    let mut expected = [(3, 2), (3, 3), (2, 2), (2, 3)].into_iter();
    hub.handler.borrow_mut().on_redraw = Some(Box::new(move |id| {
        let hub = weak.upgrade().unwrap();
        let nodes = hub.nodes();
        assert_eq!(expected.next(), Some((nodes.len(), id)));
        for node in nodes.iter() {
            assert_eq!(node.window.sync.waited.get(), node.window.id() == 3);
        }
        if id == 3 {
            let window = &nodes.last().unwrap().window;
            window.sync.waited.set(false);
            hub.destroyed(HWND::default());
            if nodes.len() == 3 {
                for node in hub.nodes().iter() {
                    node.window.request_redraw();
                }
                unsafe { SetEvent(window.sync.waitable.get()).unwrap() };
            } else {
                hub.destroyed(HWND::default());
            }
        }
    }));
    unsafe { message_loop(&hub) }.unwrap();
    assert_eq!(hub.handler.borrow().frames, 4);
}

#[test]
#[ignore]
fn measure_wake_and_redraw_dispatch() {
    for windows in [1, 6] {
        let hub = test_hub();
        let ctx = &hub as *const Shared<HubHandler> as *const ();
        for id in 1..=windows {
            add_window(&hub, id);
        }
        let first = hub.nodes.borrow()[0].clone();
        let wake = || assert!(unsafe { hub_dispatch::<HubHandler>(ctx, WM_WAKE, WPARAM(0), LPARAM(0)) });
        wake();
        first.redraw_now();
        let wakes = allocations::count(|| {
            for _ in 0..1000 {
                wake();
            }
        });
        let frames = allocations::count(|| {
            for _ in 0..1000 {
                first.redraw_now();
            }
        });
        assert_eq!(hub.handler.borrow().wakes, windows as usize * 1001);
        assert_eq!(hub.handler.borrow().frames, 1001);
        eprintln!("dispatch windows={windows} wakes={wakes:?} frames={frames:?}");
    }
}

#[test]
fn a_failed_wake_post_allows_a_retry_and_subsequent_wakes_coalesce() {
    unsafe {
        let create = || CreateWindowExW(WS_EX_TOOLWINDOW, windows::core::w!("STATIC"), PCWSTR::null(), WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap();
        let current = create();
        let stale = create();
        DestroyWindow(stale).unwrap();
        let mut waker = Win32Waker { hwnd: stale.0 as isize, pending: Arc::default() };
        waker.wake();
        waker.hwnd = current.0 as isize;
        for _ in 0..1000 {
            waker.wake();
        }
        let mut msg = MSG::default();
        let mut received = 0;
        while PeekMessageW(&mut msg, Some(current), WM_WAKE, WM_WAKE, PM_REMOVE).as_bool() {
            received += 1;
        }
        DestroyWindow(current).unwrap();
        assert_eq!(received, 1);
    }
}

fn open_options(title: &str) -> WindowOptions {
    WindowOptions { title: title.into(), placement: None, dark: false, server_decorations: false }
}

#[test]
fn nested_open_wakes_wait_for_the_handler_without_reposting() {
    let hub = test_hub();
    add_window(&hub, 1);
    let handler = hub.handler.borrow_mut();
    let nodes = hub.nodes();
    for title in ["first", "second"] {
        nodes[0].window.open_window(open_options(title));
    }
    let ctx = &hub as *const Shared<HubHandler> as *const ();
    let mut msg = MSG::default();
    unsafe {
        assert!(PeekMessageW(&mut msg, None, WM_OPEN_WINDOW, WM_OPEN_WINDOW, PM_REMOVE).as_bool());
        assert_eq!(msg.lParam.0, 0);
        assert!(hub_dispatch::<HubHandler>(ctx, msg.message, msg.wParam, msg.lParam));
        assert!(!PeekMessageW(&mut msg, None, WM_OPEN_WINDOW, WM_OPEN_WINDOW, PM_REMOVE).as_bool());
    }
    assert_eq!(hub.next_id.get(), 1);
    assert_eq!(hub.opens.pending.borrow().iter().map(|o| o.title.clone()).collect::<Vec<_>>(), ["first", "second"]);
    drop(handler);
    let mut titles = Vec::new();
    hub.drain_opens_with(|opts| titles.push(opts.title));
    assert_eq!(titles, ["first", "second"]);
    assert!(hub.opens.pending.borrow().is_empty());
}

#[test]
fn shutdown_drops_the_pending_open_queue() {
    let hub = test_hub();
    add_window(&hub, 1);
    hub.opens.pending.borrow_mut().push_back(open_options("pending"));
    let opens = Rc::downgrade(&hub.opens);
    drop(hub);
    assert!(opens.upgrade().is_none());
}

#[test]
fn a_minimized_window_remembers_whether_it_was_maximized() {
    for maximized in [true, false] {
        let window = Win32Window::new(1, HWND::default(), Rc::default());
        unsafe {
            let style = WS_OVERLAPPEDWINDOW | if maximized { WS_MAXIMIZE } else { WINDOW_STYLE(0) };
            let hwnd = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("STATIC"), PCWSTR::null(), style, 0, 0, 640, 480, None, None, None, None).unwrap();
            window.hwnd.set(hwnd);
            cloak(hwnd, true);
            let before = window.placement();
            let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
            let iconic = IsIconic(hwnd).as_bool();
            let after = window.placement();
            DestroyWindow(hwnd).unwrap();
            assert!(iconic);
            assert_eq!((before.maximized, after.maximized), (maximized, maximized));
        }
    }
}

#[test]
fn registered_classes_reject_an_incompatible_procedure() {
    unsafe {
        let mut wc = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, hInstance: GetModuleHandleW(None).unwrap().into(), lpszClassName: w!("FlitWindowRegistrationTest"), lpfnWndProc: Some(hub_proc), ..Default::default() };
        register_class(&wc).unwrap();
        register_class(&wc).unwrap();
        wc.lpfnWndProc = Some(wndproc::<HubHandler>);
        assert!(register_class(&wc).is_err());
        UnregisterClassW(wc.lpszClassName, Some(wc.hInstance)).unwrap();
    }
}
