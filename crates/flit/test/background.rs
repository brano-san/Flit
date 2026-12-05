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
fn releasing_the_graphics_resources_drops_devices_and_disconnects_late_replies() {
    let hw = Arc::new(());
    let sw = Arc::new(());
    let (tx, rx) = unbounded();
    let mut graphics = Graphics { started: Instant::now(), replies: rx, hw: Some(hw.clone()), sw: Some(sw.clone()), pending: 1 };
    assert_eq!(graphics.pending, 1);
    graphics.release();
    assert_eq!((Arc::strong_count(&hw), Arc::strong_count(&sw)), (1, 1));
    assert!(tx.send((false, Ok(hw.clone()))).is_err());
    assert!(graphics.hw.is_none() && graphics.sw.is_none());

    let (tx, rx) = unbounded();
    graphics.replies = rx;
    tx.send((true, Ok(sw))).unwrap();
    assert!(graphics.replies.try_recv().unwrap().0);
}

#[test]
fn polling_reports_only_new_successful_device_replies() {
    let (tx, rx) = unbounded();
    let mut graphics = Graphics { replies: rx, pending: 2, ..Default::default() };
    tx.send((true, Ok(()))).unwrap();
    assert!(graphics.poll(false, true));
    assert!(!graphics.poll(false, true));
    tx.send((false, Err(PlatformError::new(0, "test")))).unwrap();
    assert!(!graphics.poll(false, true));
}

#[test]
fn windows_waits_for_hardware_when_warp_arrives_first() {
    assert_eq!(gpu_choice(true, false, true, 1, Duration::ZERO), GpuChoice::WaitUntil(HARDWARE_WAIT));
    assert_eq!(gpu_choice(true, true, true, 0, Duration::ZERO), GpuChoice::Hardware);
}

#[test]
fn windows_poll_waits_for_the_delayed_hardware_reply() {
    let (tx, rx) = unbounded();
    let mut graphics = Graphics { replies: rx, pending: 2, ..Default::default() };
    tx.send((true, Ok(()))).unwrap();
    let delay = Duration::from_millis(50);
    let started = Instant::now();
    let hardware = std::thread::spawn(move || {
        std::thread::sleep(delay);
        tx.send((false, Ok(())))
    });
    let received = graphics.poll(true, true);
    let elapsed = started.elapsed();
    let sent = hardware.join().unwrap();
    assert!(received && graphics.hw.is_some() && graphics.sw.is_some());
    assert!(sent.is_ok());
    assert!(elapsed >= delay && elapsed < HARDWARE_WAIT, "{elapsed:?}");
}

#[test]
fn linux_poll_returns_with_warp_while_the_hardware_reply_is_pending() {
    let (tx, rx) = unbounded();
    let mut graphics = Graphics { replies: rx, pending: 2, ..Default::default() };
    tx.send((true, Ok(()))).unwrap();
    let (resume, wait) = crossbeam_channel::bounded(1);
    let hardware = std::thread::spawn(move || {
        let _ = wait.recv_timeout(HARDWARE_WAIT);
        tx.send((false, Ok(())))
    });
    assert!(graphics.poll(true, false));
    let only_software = graphics.sw.is_some() && graphics.hw.is_none();
    let _ = resume.send(());
    hardware.join().unwrap().unwrap();
    assert!(only_software);
    assert!(graphics.poll(false, false) && graphics.hw.is_some());
}

#[test]
fn windows_waits_for_a_first_device_even_after_the_hardware_deadline() {
    assert_eq!(gpu_choice(true, false, false, 2, HARDWARE_WAIT), GpuChoice::Wait);
}

#[test]
fn windows_uses_warp_when_hardware_fails() {
    let (tx, rx) = unbounded();
    let mut graphics = Graphics { replies: rx, pending: 2, ..Default::default() };
    tx.send((false, Err(PlatformError::new(0, "test")))).unwrap();
    tx.send((true, Ok(()))).unwrap();
    graphics.poll(true, true);
    assert_eq!(gpu_choice(true, graphics.hw.is_some(), graphics.sw.is_some(), graphics.pending, Duration::ZERO), GpuChoice::Software);
}

#[test]
fn timed_out_windows_startup_keeps_warp_when_hardware_finishes_later() {
    let (tx, rx) = unbounded();
    let mut graphics = Graphics { replies: rx, pending: 2, started: Instant::now() - HARDWARE_WAIT, ..Default::default() };
    tx.send((true, Ok(()))).unwrap();
    graphics.poll(true, true);
    assert!(graphics.sw.is_some());
    assert!(tx.send((false, Ok(()))).is_err());
    graphics.poll(false, true);
    assert!(graphics.hw.is_none());
}

#[test]
fn linux_can_show_software_before_hardware_answers() {
    assert_eq!(gpu_choice(false, false, true, 1, Duration::ZERO), GpuChoice::Software);
}

#[test]
fn a_closed_graphics_channel_stops_the_first_frame_wait() {
    let (tx, rx) = unbounded::<Gpu<()>>();
    let mut graphics = Graphics { replies: rx, pending: 2, ..Default::default() };
    drop(tx);
    graphics.poll(true, true);
    assert_eq!(gpu_choice(true, false, false, graphics.pending, Duration::ZERO), GpuChoice::Unavailable);
}
