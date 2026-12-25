use super::*;

#[derive(Default, Clone)]
struct TestInstance(Arc<Mutex<Option<(OpenSink, Wake)>>>);

thread_local! {
    static TRANSPORT: TestInstance = TestInstance::default();
}

impl TestInstance {
    fn launch(&self, open: Open) -> Instance<Self> {
        let Some((sink, wake)) = self.0.lock().unwrap().clone() else { return Instance::Primary(self.clone()) };
        let sink = sink.lock().unwrap();
        if let Some(tx) = sink.as_ref() {
            tx.send(open).unwrap();
            wake();
            Instance::Forwarded
        } else {
            Instance::Standalone(PlatformError::new(0, "closed listener"))
        }
    }
}

impl SingleInstance for TestInstance {
    fn acquire(open: &Open) -> Instance<Self> {
        TRANSPORT.with(|transport| transport.launch(open.clone()))
    }

    fn listen(self, opens: OpenSink, wake: Wake) {
        *self.0.lock().unwrap() = Some((opens, wake));
    }
}

#[test]
fn a_second_launch_wakes_the_background_instance_and_requests_its_window() {
    use flit_core::ui::background::{idle, Idle};

    let Instance::Primary(instance) = TestInstance::acquire_background() else { panic!("expected the first process") };
    let woke = Arc::new(AtomicBool::new(false));
    let flag = woke.clone();
    let (sink, opens) = open_inbox(Some(instance), Arc::new(move || flag.store(true, Ordering::Relaxed)));
    assert_eq!(idle(true, Some(true), false, !opens.is_empty()), Idle::Wait);

    let open = Open::location(&Location::parse("/tmp").unwrap(), OpenTarget::NewWindow);
    assert!(matches!(TestInstance::acquire(&open), Instance::Forwarded));
    assert!(woke.load(Ordering::Relaxed));
    assert_eq!(idle(true, Some(true), false, !opens.is_empty()), Idle::Open);
    assert_eq!(opens.try_recv().unwrap(), open);
    assert_eq!(idle(true, Some(true), true, false), Idle::Exit);
    sink.lock().unwrap().take();
    assert!(matches!(TestInstance::acquire(&Open::default()), Instance::Standalone(_)));
}

#[test]
fn a_start_accepted_while_the_last_window_closes_keeps_the_instance_running() {
    use flit_platform::single_instance::deliver;
    use flit_proto::instance::{Reply, Request};

    let (sink, opens) = open_inbox(None::<TestInstance>, Arc::new(|| {}));
    let open = Open::location(&Location::parse("/tmp").unwrap(), OpenTarget::Default);
    assert_eq!(deliver(&sink, Request::Open(open.clone())), Reply::Accepted);
    let mut taken = Vec::new();
    let closed = close_inbox(&sink, false, || {
        assert_eq!(deliver(&sink, Request::Open(Open::default())), Reply::Exiting, "nothing is accepted after the last look");
        taken.extend(opens.try_iter());
        !taken.is_empty()
    });
    assert!(!closed);
    assert_eq!(taken, std::slice::from_ref(&open));
    assert_eq!(deliver(&sink, Request::Probe), Reply::Accepted);
    assert!(close_inbox(&sink, false, || !opens.is_empty()));
    assert_eq!(deliver(&sink, Request::Open(open)), Reply::Exiting);
}

#[test]
fn startup_defers_servers_before_system_links_and_keeps_launch_metadata() {
    let server = b"smb://host/share".to_vec();
    let link = b"flit:folder?path=tmp".to_vec();
    let input = Open { paths: vec![link.clone(), server.clone()], target: OpenTarget::NewTab, ..Default::default() };
    let (initial, queued) = startup_opens(input.clone(), true);
    assert_eq!(initial, Open::default());
    assert_eq!(queued, [Open { paths: vec![server], ..Default::default() }, Open { paths: vec![link], ..input.clone() }]);
    assert_eq!(startup_opens(input.clone(), false), (Open::default(), vec![input]));
}

#[test]
fn startup_moves_non_unicode_paths_and_servers_without_copying_their_bytes() {
    let raw = vec![b'/', 0xff];
    let server = b"smb://host/share".to_vec();
    let pointers = (raw.as_ptr(), server.as_ptr());
    let (initial, queued) = startup_opens(Open { paths: vec![raw, server], ..Default::default() }, true);
    assert_eq!(initial.paths[0].as_ptr(), pointers.0);
    assert_eq!(queued[0].paths[0].as_ptr(), pointers.1);
}

#[test]
fn a_link_received_without_windows_opens_an_ordinary_window_and_stays_queued() {
    let folder = Open::location(&Location::parse("/tmp").unwrap(), OpenTarget::NewWindow);
    let link = Open { paths: vec![b"flit:folder?path=tmp".to_vec()], ..Default::default() };
    let mut queued = vec![folder.clone(), link.clone()];
    assert_eq!(super::super::take_idle_open(&mut queued), folder);
    assert_eq!(super::super::take_idle_open(&mut queued), Open::default());
    assert_eq!(queued, [link]);
}

#[test]
fn a_load_error_says_which_changes_are_lost_and_settings_come_first() {
    assert_eq!(load_error(None, None), None);
    assert!(load_error(None, Some("denied".into())).unwrap().contains("denied"));
    let both = load_error(Some("settings".into()), Some("state".into())).unwrap();
    assert!(both.contains("settings") && !both.contains("state"), "{both}");
}

#[test]
fn a_new_window_still_asks_for_its_background_image_after_the_early_effects() {
    let image = Value::Text(if cfg!(windows) { r"C:\back.png" } else { "/back.png" }.into());
    let index = flit_core::ui::settings::index("appearance.background_image").unwrap();
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1100, 720), Instant::now());
    assert!(early_effects(&mut app).iter().any(|e| matches!(e, Effect::Provider { .. })));
    assert!(!app.has_effects(), "no image, no request");
    app.apply_settings(&[(index, image)]);
    early_effects(&mut app);
    let left: Vec<_> = app.drain_effects().collect();
    assert!(matches!(left[..], [Effect::Backdrop { .. }]), "{left:?}");
}

#[test]
fn moving_a_window_is_noticed_when_its_focus_changes() {
    use super::super::refreshes_placement;
    assert!(refreshes_placement(&Event::Focus(false)) && refreshes_placement(&Event::Focus(true)));
    assert!(refreshes_placement(&Event::Resized { width: 1, height: 1 }));
    assert!(!refreshes_placement(&Event::MouseLeave));
}

#[test]
fn an_update_restarts_only_when_no_window_has_running_file_operations() {
    use super::super::preferences::restart_ready;
    assert!(restart_ready([].into_iter()));
    assert!(restart_ready([0, 0].into_iter()));
    assert!(!restart_ready([0, 2].into_iter()));
}

#[test]
fn the_restore_question_moves_to_another_window_when_its_window_closes() {
    let app = || App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1100, 720), Instant::now());
    let mut apps = [app(), app(), app()];
    apps[0].offer_restore();
    assert!(!ask_again(apps.iter_mut()), "one window still asks");
    assert!(ask_again(apps[1..].iter_mut()));
    assert_eq!(apps.each_ref().map(App::offers_restore), [true, true, false]);
    assert!(!ask_again([].into_iter()));
}
