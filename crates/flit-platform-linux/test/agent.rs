use super::*;
use crate::temp::Temp;
use crossbeam_channel::Receiver;
use flit_core::listing::ChangeKind;
use flit_core::Meta;
use flit_proto::transport::write_frame;
use std::collections::HashMap;
use std::io::PipeWriter;
use std::path::Path;

#[path = "../../../tools/measure/allocations.rs"]
mod allocations;

#[test]
#[ignore]
fn writer_io_probe() {
    let (tx, rx) = unbounded();
    let mut batch = EntryBatch::default();
    for i in 0..4096 {
        batch.push(format!("Документ {i:04}.txt").as_bytes(), Meta { size: i, ..Default::default() });
    }
    let event = Event::Entries { id: 42, batch };
    tx.send(event.clone()).unwrap();
    drop(tx);
    let mut buf = Vec::with_capacity(256 << 10);
    let (calls, size) = allocations::count(|| write_loop(&mut buf, hello("abc".into()), rx, &Mutex::default(), &Mutex::default(), MAX_FRAME));
    println!("writer calls={calls} bytes={size} len={}", buf.len());
    assert_eq!(buf.len(), 126873);
    let mut input = buf.as_slice();
    read_hello(&mut input, &hello("abc".into())).unwrap();
    assert_eq!(read_frame::<_, Event>(&mut input, &mut Vec::new()).unwrap(), event);
    assert!(input.is_empty());
}

thread_local! {
    pub(super) static REJECT_SIZE_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[test]
fn queued_frames_flush_in_order_before_the_queue_is_empty() {
    #[derive(Default)]
    struct Output {
        bytes: Vec<u8>,
        flushed: Vec<usize>,
    }

    impl Write for Output {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.bytes.write(&data[..data.len().min(4096)])
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushed.push(self.bytes.len());
            Ok(())
        }
    }

    let mut batch = EntryBatch::default();
    for _ in 0..4096 {
        batch.push(&[b'a'; 128], Meta::default());
    }
    let (tx, rx) = unbounded();
    for id in 1..=3 {
        tx.send(Event::Entries { id, batch: batch.clone() }).unwrap();
    }
    drop(tx);
    let mut out = Output::default();
    let ours = hello("test".into());
    write_loop(&mut out, ours.clone(), rx, &Mutex::default(), &Mutex::default(), MAX_FRAME);
    assert_eq!(out.flushed.len(), 3);
    let mut input = out.bytes.as_slice();
    read_hello(&mut input, &ours).unwrap();
    for id in 1..=3 {
        let event: Event = read_frame(&mut input, &mut Vec::new()).unwrap();
        assert_eq!(event, Event::Entries { id, batch: batch.clone() });
        if id == 2 {
            assert_eq!(out.flushed[1], out.bytes.len() - input.len());
        }
    }
    assert!(input.is_empty());
}

struct Client {
    to: PipeWriter,
    from: Receiver<Event>,
    agent: std::thread::JoinHandle<Result<(), ProtoError>>,
    reader: std::thread::JoinHandle<()>,
}

impl Client {
    fn start(trash: Option<Trash>) -> Self {
        let (req_r, mut req_w) = std::io::pipe().unwrap();
        let (mut ev_r, ev_w) = std::io::pipe().unwrap();
        let agent = std::thread::spawn(move || serve(req_r, ev_w, "test-build".into(), trash));
        let theirs = read_hello(&mut ev_r, &hello(String::new())).unwrap();
        assert_eq!(theirs.build, "test-build");
        write_frame(&mut req_w, &hello("client".into())).unwrap();
        let (tx, from) = unbounded();
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            while let Ok(ev) = read_frame::<_, Event>(&mut ev_r, &mut buf) {
                ev.validate(false).unwrap();
                if tx.send(ev).is_err() {
                    return;
                }
            }
        });
        Self { to: req_w, from, agent, reader }
    }

    fn shutdown(mut self) {
        self.send(Request::Shutdown);
        assert!(matches!(self.from.recv_timeout(Duration::from_secs(5)), Err(crossbeam_channel::RecvTimeoutError::Disconnected)));
        self.agent.join().unwrap().unwrap();
        self.reader.join().unwrap();
    }

    fn send(&mut self, r: Request) {
        write_frame(&mut self.to, &r).unwrap();
    }

    fn next(&self) -> Event {
        self.from.recv_timeout(Duration::from_secs(5)).expect("agent answers")
    }

    fn list(&mut self, id: ReqId, dir: &Path) -> (HashMap<Vec<u8>, Meta>, usize, Option<FsError>) {
        self.send(Request::List { id, path: fs_path(dir) });
        let (mut names, mut batches) = (HashMap::new(), 0);
        loop {
            match self.next() {
                Event::Entries { id: got, batch } if got == id => {
                    batches += 1;
                    names.extend(batch.entries(false).unwrap().map(|(n, m)| (n.to_vec(), m)));
                }
                Event::ListDone { id: got, error } if got == id => return (names, batches, error),
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}

fn fs_path(p: &Path) -> FsPath {
    FsPath::parse_bytes(p.as_os_str().as_bytes()).unwrap()
}

#[test]
fn read_cancellation_only_removes_the_matching_worker() {
    let (events, _rx) = unbounded();
    let ctx = Ctx { events, reads: Arc::default(), ops: Arc::default(), paths: Arc::default(), trash: Arc::new(None), lang: Arc::default() };
    let first = ctx.start_read(1);
    ctx.cancel(1);
    assert!(first.load(Ordering::Relaxed));
    let second = ctx.start_read(1);
    assert!(!ctx.finish(1, &first));
    assert!(ctx.finish(1, &second));
    for id in 1..=1024 {
        ctx.cancel(id);
    }
    assert!(ctx.reads.lock().unwrap().is_empty());
}

#[test]
fn late_cancellations_do_not_accumulate_or_cancel_new_requests() {
    let t = Temp::new("agent-late-cancel");
    t.file("first", 1);
    let mut client = Client::start(None);
    assert_eq!(client.list(1, t.path()).0.len(), 1);
    for id in 1..=1024 {
        client.send(Request::Cancel { id });
    }
    t.file("second", 2);
    assert_eq!(client.list(1, t.path()).0[b"second".as_slice()].size, 2);
    client.shutdown();
}

#[test]
fn lists_exact_linux_names_with_metadata() {
    let t = Temp::new("agent-list");
    t.file("a:b", 4);
    t.file(".dot", 0);
    std::fs::write(t.path().join(OsStr::from_bytes(b"x\\y\xFF")), b"z").unwrap();
    std::fs::create_dir(t.path().join("dir")).unwrap();
    let mut c = Client::start(None);
    let (names, _, error) = c.list(1, t.path());
    assert_eq!(error, None);
    assert_eq!(names.len(), 4);
    assert_eq!(names[&b"a:b"[..]].size, 4);
    assert_eq!(names[&b".dot"[..]].attrs, flit_core::attr::HIDDEN);
    assert_eq!(names[&b"x\\y\xFF"[..]].size, 1);
    assert_eq!(names[&b"dir"[..]].attrs, flit_core::attr::DIR);
    let (_, _, error) = c.list(2, &t.path().join("missing"));
    assert_eq!(error.unwrap().kind, FsErrorKind::NotFound);
    c.send(Request::List { id: 3, path: FsPath::parse(r"C:\Windows").unwrap() });
    assert_eq!(c.next(), Event::ListDone { id: 3, error: Some(UNAVAILABLE) });
    c.shutdown();
}

#[test]
fn large_folders_stream_in_batches() {
    let t = Temp::new("agent-big");
    for i in 0..10_000 {
        std::fs::File::create(t.path().join(format!("file-{i:05}"))).unwrap();
    }
    let mut c = Client::start(None);
    let (names, batches, error) = c.list(7, t.path());
    assert_eq!((names.len(), error), (10_000, None));
    assert!(batches >= 3, "{batches}");
    c.shutdown();
}

#[test]
fn stat_watch_and_cancel() {
    let t = Temp::new("agent-watch");
    t.file("f", 9);
    let mut c = Client::start(None);
    c.send(Request::Stat { id: 1, path: fs_path(&t.path().join("f")) });
    assert!(matches!(c.next(), Event::Stat { id: 1, result: Ok(Meta { size: 9, .. }) }));
    c.send(Request::Stat { id: 2, path: fs_path(&t.path().join("nope")) });
    assert!(matches!(c.next(), Event::Stat { id: 2, result: Err(FsError { kind: FsErrorKind::NotFound, .. }) }));
    c.send(Request::Watch { id: 3, path: fs_path(t.path()) });
    c.send(Request::Stat { id: 4, path: fs_path(t.path()) });
    assert!(matches!(c.next(), Event::Stat { id: 4, .. }));
    t.file("new", 2);
    match c.next() {
        Event::Changes { id: 3, changes } => assert!(changes.iter().any(|ch| ch.name == b"new" && ch.kind == ChangeKind::Added && ch.meta.unwrap().size == 2)),
        other => panic!("unexpected {other:?}"),
    }
    c.send(Request::Cancel { id: 3 });
    c.send(Request::Stat { id: 5, path: fs_path(t.path()) });
    assert!(matches!(c.next(), Event::Stat { id: 5, .. }));
    t.file("later", 1);
    assert!(c.from.recv_timeout(Duration::from_millis(300)).is_err());
    c.shutdown();
}

#[test]
fn rejected_size_worker_completes_every_index_and_allows_idle_shutdown() {
    use flit_core::provider::GenToken;
    use flit_core::{ProviderEvent, ProviderRequest};
    use flit_platform::{AgentLauncher, AgentProcess, Clipboard, Provider, Timing, WslProvider};

    struct Launcher(Sender<Duration>);

    impl AgentLauncher for Launcher {
        fn build(&self) -> &str {
            "test-build"
        }

        fn launch(&self) -> io::Result<AgentProcess> {
            let (req_r, req_w) = io::pipe()?;
            let (ev_r, ev_w) = io::pipe()?;
            let build = self.build().to_owned();
            let stopped = self.0.clone();
            std::thread::spawn(move || {
                REJECT_SIZE_WORKER.set(true);
                serve(req_r, ev_w, build, None).unwrap();
            });
            Ok(AgentProcess {
                input: Box::new(req_w),
                output: Box::new(ev_r),
                stop: Box::new(move |grace| {
                    let _ = stopped.send(grace);
                }),
            })
        }

        fn deliver(&self) -> io::Result<()> {
            panic!("unexpected agent delivery")
        }
    }

    struct Local;
    impl Provider for Local {
        fn submit(&self, _: ProviderRequest) {
            panic!("unexpected fallback")
        }
    }

    let (stop, stopped) = unbounded();
    let (tx, events) = unbounded();
    let timing = Timing { idle: Duration::from_millis(50), ..Timing::default() };
    let client = WslProvider::new("Ubuntu".into(), Some(Box::new(Launcher(stop))), Arc::new(Local), tx, Arc::new(|| {}), timing, Clipboard::default()).unwrap();
    let cancel = GenToken::default();
    cancel.set(7);
    client.submit(ProviderRequest::DirSizes { tab: 1, gen: 7, dir: FsPath::parse("/").unwrap(), items: vec![(3, b"one".to_vec()), (42, b"two".to_vec())], cancel, allowed: [true; 3] });
    for wanted in [3, 42] {
        let event = events.recv_timeout(Duration::from_secs(5)).expect("folder size reply");
        assert!(matches!(event, ProviderEvent::DirSize { tab: 1, gen: 7, idx, stats: DirStats { partial: true, .. } } if idx == wanted));
    }
    assert_eq!(stopped.recv_timeout(Duration::from_secs(5)).unwrap(), timing.stop_grace);
}

#[test]
fn folder_sizes_refuse_forged_names() {
    let t = Temp::new("agent-sizes");
    std::fs::create_dir_all(t.path().join("a/b")).unwrap();
    t.file("a/b/x", 1000);
    t.file("a/y", 24);
    let mut c = Client::start(None);
    c.send(Request::DirSizes { id: 9, dir: fs_path(t.path()), items: vec![(3, b"a".to_vec()), (4, b"../etc".to_vec()), (5, b"..".to_vec())] });
    let mut got: Vec<(u32, u64)> = (0..3)
        .map(|_| match c.next() {
            Event::DirSize { id: 9, idx, stats } => (idx, stats.size),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    got.sort();
    assert_eq!(got, [(3, 1024), (4, 0), (5, 0)]);
    c.shutdown();
}

impl Client {
    fn op(&mut self, id: ReqId, op: FileOp) {
        self.send(Request::Op { id, op, policy: None });
    }

    fn done(&self, id: ReqId) -> (Option<String>, Vec<(FsPath, FsPath)>) {
        loop {
            match self.next() {
                Event::OpProgress { id: got, .. } | Event::OpUndo { id: got, .. } | Event::OpReplaced { id: got, .. } if got == id => {}
                Event::OpDone { id: got, error, items } if got == id => return (error.map(|e| e.message), items),
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}

#[test]
fn trash_operation_moves_to_the_freedesktop_trash_and_back() {
    let t = Temp::new("agent-trash");
    let victim = t.file("victim", 3);
    let mut c = Client::start(Some(Trash::new(t.path().join("data/Trash"), unsafe { libc::getuid() })));
    c.op(1, FileOp::Trash(vec![fs_path(&victim)]));
    let trashed = fs_path(&t.path().join("data/Trash/files/victim"));
    assert_eq!(c.done(1), (None, vec![(fs_path(&victim), trashed.clone())]));
    assert!(!victim.exists());
    c.op(2, FileOp::Trash(vec![fs_path(&t.path().join("gone")), fs_path(&t.path().join("gone2"))]));
    let (Some(e), items) = c.done(2) else { panic!() };
    assert!(e.starts_with("2 items failed. Cannot move") && items.is_empty(), "{e}");
    c.op(3, FileOp::Restore(vec![(trashed.clone(), fs_path(&victim))]));
    assert_eq!(c.done(3), (None, vec![(trashed, fs_path(&victim))]));
    assert!(victim.exists());
    c.op(4, FileOp::Delete(vec![fs_path(&t.path().join("data"))]));
    assert_eq!(c.done(4).0, None);
    assert!(!t.path().join("data").exists());
    c.shutdown();
}

#[test]
fn the_agent_checks_a_rename_before_undoing_it_on_the_same_filesystem() {
    let t = Temp::new("agent-undo-rename");
    let old = t.file("before", 3);
    let new = t.path().join("after");
    let mut client = Client::start(None);
    client.op(1, FileOp::Rename { item: fs_path(&old), name: b"after".to_vec() });
    let plan = loop {
        match client.next() {
            Event::OpProgress { id: 1, .. } => {}
            Event::OpUndo { id: 1, undo: Undo::Checked(plan) } => break plan,
            event => panic!("unexpected {event:?}"),
        }
    };
    assert_eq!(client.done(1), (None, vec![(fs_path(&old), fs_path(&new))]));
    std::fs::write(&old, b"do not overwrite").unwrap();
    client.send(Request::Replay { id: 2, plan: plan.clone() });
    let (error, items) = client.done(2);
    assert!(error.is_some() && items.is_empty());
    assert_eq!(std::fs::read(&old).unwrap(), b"do not overwrite");
    std::fs::remove_file(&old).unwrap();
    client.send(Request::Replay { id: 3, plan });
    assert_eq!(client.done(3), (None, vec![(fs_path(&new), fs_path(&old))]));
    assert!(old.exists() && !new.exists());
    client.shutdown();
}

#[test]
fn conflicts_are_reviewed_before_writes_and_cancel_stops_the_operation() {
    let t = Temp::new("agent-ask");
    t.file("a", 1);
    std::fs::create_dir(t.path().join("dst")).unwrap();
    t.file("dst/a", 2);
    let mut c = Client::start(None);
    let copy = FileOp::Copy { items: vec![fs_path(&t.path().join("a"))], dest: fs_path(&t.path().join("dst")) };
    c.op(1, copy.clone());
    let conflict = loop {
        match c.next() {
            Event::OpProgress { .. } => {}
            Event::OpConflicts { id: 1, mut conflicts } => {
                assert_eq!(conflicts.len(), 1);
                break conflicts.pop().unwrap();
            }
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!((conflict.target, conflict.to.size), (fs_path(&t.path().join("dst/a")), 2));
    assert!(!t.path().join("dst/a (2)").exists());
    c.send(Request::ConflictAnswers { id: 1, choices: Some(vec![flit_core::provider::Resolve::KeepBoth]) });
    assert_eq!(c.done(1), (None, vec![(fs_path(&t.path().join("a")), fs_path(&t.path().join("dst/a (2)")))]));
    c.op(2, copy);
    while !matches!(c.next(), Event::OpConflicts { id: 2, .. }) {}
    c.send(Request::Cancel { id: 2 });
    let (error, items) = c.done(2);
    assert_eq!((error.as_deref(), items), (Some(flit_platform::CANCELLED), Vec::new()));
    c.send(Request::Op { id: 3, op: FileOp::Copy { items: vec![fs_path(&t.path().join("a"))], dest: fs_path(&t.path().join("dst")) }, policy: Some(flit_core::provider::Resolve::Skip) });
    assert_eq!(c.done(3), (None, Vec::new()), "a policy answers without asking");
    c.shutdown();
}

#[test]
fn copies_and_links_are_named_in_the_language_flit_speaks() {
    let t = Temp::new("agent-lang");
    let a = t.file("a.txt", 1);
    let here = fs_path(t.path());
    let mut c = Client::start(None);
    c.send(Request::Lang { code: "ru".into() });
    c.op(1, FileOp::Copy { items: vec![fs_path(&a)], dest: here.clone() });
    assert_eq!(c.done(1), (None, vec![(fs_path(&a), here.join("a - копия.txt".as_bytes()))]));
    c.op(2, FileOp::Link { items: vec![fs_path(&a)], dest: here.clone() });
    assert_eq!(c.done(2).1, [(fs_path(&a), here.join("Ссылка на a.txt".as_bytes()))]);
    c.send(Request::Lang { code: "en".into() });
    c.op(3, FileOp::Copy { items: vec![fs_path(&a)], dest: here.clone() });
    assert_eq!(c.done(3).1, [(fs_path(&a), here.join(b"a - Copy.txt"))]);
    let mut other = Client::start(None);
    other.op(1, FileOp::Copy { items: vec![fs_path(&a)], dest: here.clone() });
    assert_eq!(other.done(1).1, [(fs_path(&a), here.join(b"a - Copy (2).txt"))], "a session that was told nothing speaks English");
    other.shutdown();
    c.shutdown();
}

#[test]
fn shutdown_eof_and_garbage_end_the_session() {
    Client::start(None).shutdown();
    let c = Client::start(None);
    drop(c.to);
    assert!(matches!(c.from.recv_timeout(Duration::from_secs(5)), Err(crossbeam_channel::RecvTimeoutError::Disconnected)));
    c.agent.join().unwrap().unwrap();
    c.reader.join().unwrap();
    let (req_r, mut req_w) = std::io::pipe().unwrap();
    let (_ev_r, ev_w) = std::io::pipe().unwrap();
    req_w.write_all("w\0s\0l\0:\0 \0".as_bytes()).unwrap();
    drop(req_w);
    assert!(matches!(serve(req_r, ev_w, String::new(), None), Err(ProtoError::NotFlit)));
}

#[test]
fn a_batch_over_the_frame_limit_falls_back_to_the_first_individual_question() {
    use flit_core::provider::{Conflict, Resolve};

    let prefix = format!("/{}", vec!["a".repeat(240); 8].join("/"));
    let conflicts: Vec<_> = (0..5000).map(|i| Conflict { source: FsPath::parse(&format!("{prefix}/in/{i}")).unwrap(), target: FsPath::parse(&format!("{prefix}/out/{i}")).unwrap(), from: Meta::default(), to: Meta::default() }).collect();
    let ctl = OpCtl::default();
    assert!(review_conflicts(1, conflicts.clone(), &ctl, |_| panic!("oversized event was sent")));
    assert_eq!(ctl.resolve(&conflicts[0], || ctl.answer(Resolve::Skip, true)), Some(Resolve::Skip));
    assert_eq!(ctl.resolve(&conflicts[1], || panic!("apply to all did not arrive")), Some(Resolve::Skip));

    let ctl = OpCtl::default();
    assert!(review_conflicts(2, vec![conflicts[0].clone()], &ctl, |event| {
        assert!(matches!(event, Event::OpConflicts { id: 2, conflicts } if conflicts.len() == 1));
        ctl.answer_conflicts(vec![Resolve::KeepBoth]);
    }));
    assert_eq!(ctl.planned_conflict(&conflicts[0]), Some(Resolve::KeepBoth));
}

#[test]
fn disconnecting_while_a_conflict_is_open_unblocks_the_operation() {
    for shutdown in [true, false] {
        let dir = Temp::new("agent-hangup");
        dir.file("a", 1);
        std::fs::create_dir(dir.path().join("dst")).unwrap();
        dir.file("dst/a", 2);
        let mut client = Client::start(None);
        client.op(1, FileOp::Copy { items: vec![fs_path(&dir.path().join("a"))], dest: fs_path(&dir.path().join("dst")) });
        while !matches!(client.next(), Event::OpConflicts { id: 1, .. }) {}
        if shutdown {
            client.send(Request::Shutdown);
        }
        drop(client.to);
        client.agent.join().unwrap().unwrap();
        let limit = Instant::now() + Duration::from_secs(3);
        while client.from.recv_deadline(limit).is_ok() {}
        assert!(matches!(client.from.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected)));
        client.reader.join().unwrap();
        assert_eq!(std::fs::metadata(dir.path().join("dst/a")).unwrap().len(), 2);
    }
}

#[test]
fn oversized_reports_send_one_failure_without_undo_and_keep_the_next_operation() {
    let path = FsPath::parse(&format!("/{}", "x".repeat(200))).unwrap();
    let (tx, rx) = unbounded();
    let done = |id| Event::OpDone { id, error: None, items: Vec::new() };
    tx.send(Event::OpPerformed { id: 1, op: FileOp::Delete(vec![path.clone()]) }).unwrap();
    tx.send(Event::OpUndo { id: 1, undo: Undo::Unavailable }).unwrap();
    tx.send(done(1)).unwrap();
    tx.send(Event::OpUndo { id: 2, undo: Undo::Unavailable }).unwrap();
    tx.send(Event::OpDone { id: 2, error: None, items: vec![(path.clone(), path.clone())] }).unwrap();
    tx.send(Event::OpReplaced { id: 3, targets: vec![(path.clone(), None)] }).unwrap();
    tx.send(done(3)).unwrap();
    let plan = flit_core::undo::Replay { steps: vec![FileOp::Trash(vec![path])], checks: Vec::new(), recheck_tree: false, captured_ns: None };
    tx.send(Event::OpUndo { id: 4, undo: Undo::Checked(plan) }).unwrap();
    tx.send(done(4)).unwrap();
    tx.send(done(5)).unwrap();
    drop(tx);
    let mut out = Vec::new();
    let ours = hello("test".into());
    write_loop(&mut out, ours.clone(), rx, &Mutex::default(), &Mutex::default(), 128);
    let mut input = out.as_slice();
    read_hello(&mut input, &ours).unwrap();
    for id in 1..=4 {
        let event: Event = read_frame(&mut input, &mut Vec::new()).unwrap();
        assert_eq!(event, Event::OpDone { id, error: Some(S::ErrorsOpsReportTooLarge.en().into()), items: Vec::new() });
    }
    assert_eq!(read_frame::<_, Event>(&mut input, &mut Vec::new()).unwrap(), done(5));
    assert!(input.is_empty());
}

#[test]
fn oversized_question_cancels_the_waiter_and_suppresses_late_success() {
    let ctl = OpCtl::new(None);
    let ops = Mutex::new(HashMap::from([(8, ctl.clone())]));
    let (tx, rx) = unbounded();
    let failure = flit_core::provider::Failure { path: FsPath::parse("/test").unwrap(), error: "x".repeat(256).into(), fatal: false };
    tx.send(Event::OpFailure { id: 8, failure }).unwrap();
    tx.send(Event::OpDone { id: 8, error: None, items: Vec::new() }).unwrap();
    drop(tx);
    let mut out = Vec::new();
    let ours = hello("test".into());
    write_loop(&mut out, ours.clone(), rx, &ops, &Mutex::new(Lang::Ru), 128);
    assert!(ctl.is_cancelled());
    let mut input = out.as_slice();
    read_hello(&mut input, &ours).unwrap();
    assert_eq!(read_frame::<_, Event>(&mut input, &mut Vec::new()).unwrap(), Event::OpDone { id: 8, error: Some(S::ErrorsOpsReportTooLarge.in_lang(Lang::Ru).into()), items: Vec::new() });
    assert!(input.is_empty());
}

#[test]
fn shutting_down_during_a_copy_removes_the_partial_file() {
    let t = Temp::new("agent-shutdown-copy");
    let source = t.file("big", 64 << 20);
    let into = t.path().join("into");
    std::fs::create_dir(&into).unwrap();
    let mut c = Client::start(None);
    c.send(Request::Op { id: 1, op: FileOp::Copy { items: vec![fs_path(&source)], dest: fs_path(&into) }, policy: None });
    c.send(Request::CopyLimit { id: 1, megabytes_per_second: 8 });
    let end = Instant::now() + Duration::from_secs(5);
    while !into.join("big").metadata().is_ok_and(|m| m.len() > 0) {
        assert!(Instant::now() < end, "the copy never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    c.send(Request::Shutdown);
    c.agent.join().unwrap().unwrap();
    assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
}

fn held_copy(name: &str) -> (Temp, Client, std::path::PathBuf) {
    let t = Temp::new(name);
    for dir in ["photos", "backup", "backup/photos"] {
        std::fs::create_dir(t.path().join(dir)).unwrap();
    }
    t.file("photos/a", 1);
    t.file("photos/b", 3);
    t.file("backup/photos/a", 2);
    let mut client = Client::start(None);
    let source = t.path().join("photos");
    client.op(1, FileOp::Copy { items: vec![fs_path(&source)], dest: fs_path(&t.path().join("backup")) });
    while !matches!(client.next(), Event::OpConflicts { id: 1, .. }) {}
    (t, client, source)
}

fn queued(client: &Client, id: ReqId) {
    let event = client.next();
    assert!(matches!(event, Event::OpProgress { id: got, progress } if got == id && progress.stage == flit_core::provider::Stage::Queued), "{event:?}");
}

#[test]
fn deleting_the_source_of_a_running_copy_waits_until_the_copy_is_complete() {
    let (t, mut c, source) = held_copy("agent-queue");
    c.op(2, FileOp::Delete(vec![fs_path(&source)]));
    queued(&c, 2);
    let copied = fs_path(&t.path().join("backup/photos/a"));
    let undo = flit_core::undo::Replay {
        steps: vec![FileOp::Rename { item: copied.clone(), name: b"before".to_vec() }],
        checks: vec![(copied.clone(), Some(flit_core::undo::Stamp { size: 2, modified: 0, device: 0, file: 0, access: None })), (copied.parent().unwrap().join(b"before"), None)],
        recheck_tree: false,
        captured_ns: None,
    };
    c.send(Request::Replay { id: 3, plan: undo });
    queued(&c, 3);
    t.file("other", 1);
    c.op(4, FileOp::Delete(vec![fs_path(&t.path().join("other"))]));
    assert_eq!(c.done(4).0, None, "an operation elsewhere does not wait");
    assert!(source.join("a").exists() && source.join("b").exists());
    c.send(Request::Cancel { id: 3 });
    assert_eq!(c.done(3), (Some(flit_platform::CANCELLED.into()), Vec::new()));
    c.send(Request::ConflictAnswers { id: 1, choices: Some(vec![flit_core::provider::Resolve::Replace; 2]) });
    let mut finished = Vec::new();
    while finished.len() < 2 {
        if let Event::OpDone { id, error, .. } = c.next() {
            finished.push((id, error));
        }
    }
    assert_eq!(finished, [(1, None), (2, None)]);
    assert!(!source.exists());
    assert_eq!([1, 3], ["a", "b"].map(|name| std::fs::metadata(t.path().join("backup/photos").join(name)).unwrap().len()));
    c.shutdown();
}

#[test]
fn a_queued_operation_can_be_cancelled_and_never_outlives_the_session() {
    let (_t, mut c, source) = held_copy("agent-queue-cancel");
    c.op(2, FileOp::Delete(vec![fs_path(&source)]));
    queued(&c, 2);
    c.send(Request::Cancel { id: 2 });
    assert_eq!(c.done(2), (Some(flit_platform::CANCELLED.into()), Vec::new()));
    c.op(3, FileOp::Delete(vec![fs_path(&source)]));
    queued(&c, 3);
    c.send(Request::Shutdown);
    c.agent.join().unwrap().unwrap();
    assert!(source.join("a").exists() && source.join("b").exists());
}
