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
