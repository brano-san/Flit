use super::*;
use crate::OpOutcome;
use flit_core::listing::Meta;
use flit_core::provider::{MountReply, OpProgress};
use flit_core::ui::{Bitmap, IconRequest};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

struct MemFs(HashMap<Vec<u8>, Vec<(&'static str, bool, u64)>>);

impl Fs for MemFs {
    fn read_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        let items = self.0.get(dir.as_bytes()).ok_or(FsError { kind: flit_core::FsErrorKind::NotFound, code: 2 })?;
        for chunk in items.chunks(2) {
            for &(n, d, s) in chunk {
                out.push(n.as_bytes(), Meta { size: s, attrs: if d { attr::DIR } else { 0 }, ..Default::default() });
            }
            if !out.batch_done() {
                break;
            }
        }
        Ok(())
    }
    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        Some(false)
    }
    fn cluster_size(&self, _: &FsPath) -> u64 {
        4
    }
}

struct NoWatch;

#[test]
fn final_snapshot_releases_large_order_slack() {
    let mut l = Listing::default();
    let mut keys = SortKeys::new(CaseMode::Insensitive);
    for i in 0..16_385 {
        let name = format!("Screenshot ({}).png", i * 7919 % 100_000);
        l.push(name.as_bytes(), Meta::default());
        keys.push(name.as_bytes());
    }
    let path = FsPath::parse(r"C:\bench").unwrap();
    let snap = snapshot(1, &path, l, keys, ViewSpec::default(), true, None, Duration::ZERO);
    assert_eq!(snap.order.len(), 16_385);
    assert_eq!(snap.order.capacity(), snap.order.len());
}

#[test]
fn size_policy_distinguishes_ssd_hdd_and_mounted_network_paths() {
    struct MediaFs {
        spinning: bool,
        network: bool,
    }
    impl Fs for MediaFs {
        fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            panic!("unexpected directory walk")
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            Some(self.spinning)
        }
        fn remote(&self, _: &FsPath) -> bool {
            self.network
        }
        fn dir_sizes(&self, _: &FsPath, items: &[(u32, Vec<u8>)], _: &(dyn Fn() -> bool + Sync), report: &(dyn Fn(u32, DirStats) + Sync)) {
            for (i, _) in items {
                report(*i, DirStats::default());
            }
        }
    }
    for (spinning, network, kind) in [(false, false, 0), (true, false, 1), (false, true, 2), (true, true, 2)] {
        for enabled in 0..3 {
            let (tx, rx) = unbounded();
            let cancel = GenToken::default();
            let gen = 1;
            cancel.set(gen);
            let mut allowed = [false; 3];
            allowed[enabled] = true;
            let job = SizesJob { tab: 1, gen, dir: FsPath::parse("/home/user/HDD").unwrap(), items: vec![(4, b"child".to_vec())], cancel, allowed };
            let wake: Wake = Arc::new(|| {});
            run_sizes(&MediaFs { spinning, network }, job, &tx, &wake, &Progress::default());
            let event = rx.try_recv().unwrap();
            assert_eq!(matches!(event, ProviderEvent::DirSize { idx: 4, .. }), enabled == kind);
            assert_eq!(matches!(event, ProviderEvent::SizesSkipped { .. }), enabled != kind);
        }
    }
}
impl Watcher for NoWatch {
    fn new(_: Sender<ProviderEvent>, _: Wake) -> Result<Self, PlatformError> {
        Ok(NoWatch)
    }
    fn watch(&mut self, _: TabId, _: u64, _: Option<&FsPath>) {}
}

struct NoShell;
impl Shell for NoShell {
    fn new() -> Result<Self, PlatformError> {
        Ok(NoShell)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Err(PlatformError::new(5, "denied"))
    }
}
impl FileOps for NoShell {
    fn file_op(&mut self, op: &FileOp, _: &Job) -> OpOutcome {
        let items = match op {
            FileOp::Trash(v) => v.iter().map(|p| (p.clone(), p.clone())).collect(),
            _ => Vec::new(),
        };
        OpOutcome { items, error: None }
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

fn p(s: &str) -> FsPath {
    FsPath::parse(s).unwrap()
}

fn fs() -> MemFs {
    let mut m = HashMap::new();
    m.insert(p(r"C:\r").as_bytes().to_vec(), vec![("b.txt", false, 5), ("sub", true, 0), ("a.txt", false, 7), ("c", false, 1), ("d", false, 1)]);
    m.insert(p(r"C:\r\sub").as_bytes().to_vec(), vec![("x", false, 100), ("deep", true, 0)]);
    m.insert(p(r"C:\r\sub\deep").as_bytes().to_vec(), vec![("y", false, 20)]);
    MemFs(m)
}

#[test]
fn list_streams_sorted_snapshots_and_sizes() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(fs(), 2, tx, Arc::new(|| {})).unwrap();
    let slot = Arc::new(SnapshotSlot::default());
    let cancel = GenToken::default();
    cancel.set(3);
    provider.submit(ProviderRequest::List { tab: 1, gen: 3, path: p(r"C:\r"), view: ViewSpec::default(), case: CaseMode::Insensitive, out: slot.clone(), cancel: cancel.clone() });
    let snap = loop {
        if let Some(s) = slot.take().filter(|s| s.done) {
            break s;
        }
        std::thread::yield_now();
    };
    let names: Vec<_> = snap.order.iter().map(|&i| String::from_utf8_lossy(snap.listing.name(i)).into_owned()).collect();
    assert_eq!(names, ["sub", "a.txt", "b.txt", "c", "d"]);
    assert_eq!(snap.gen, 3);
    provider.submit(ProviderRequest::DirSizes { tab: 1, gen: 3, dir: p(r"C:\r"), items: vec![(1, b"sub".to_vec())], cancel: cancel.clone(), allowed: [true; 3] });
    let ProviderEvent::DirSize { tab: 1, gen: 3, idx: 1, stats } = rx.recv_timeout(Duration::from_secs(5)).unwrap() else { panic!("folder size expected") };
    assert_eq!((stats.size, stats.partial), (120, false));
    provider.submit(ProviderRequest::Open { tab: 4, path: p(r"C:\r\a.txt") });
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { tab: 4, id: 0, error: Some(_), report: None }));
    let trash = FileOp::Trash(vec![p(r"C:\r\c")]);
    provider.submit(ProviderRequest::Op { tab: 9, id: 3, op: trash.clone(), ctl: OpCtl::default() });
    let report = Some(OpReport::new(trash, vec![(p(r"C:\r\c"), p(r"C:\r\c"))]));
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { tab: 9, id: 3, error: None, report });
}

static RELEASE_OP: AtomicBool = AtomicBool::new(false);

struct BusyShell;
impl Shell for BusyShell {
    fn new() -> Result<Self, PlatformError> {
        Ok(BusyShell)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Err(PlatformError::new(5, "denied"))
    }
}
impl FileOps for BusyShell {
    fn file_op(&mut self, _: &FileOp, _: &Job) -> OpOutcome {
        while !RELEASE_OP.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        OpOutcome::default()
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

#[test]
fn open_is_not_queued_behind_a_running_op() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, BusyShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    provider.submit(ProviderRequest::Op { tab: 1, id: 5, op: FileOp::Copy { items: vec![p(r"C:\r\a.txt")], dest: p(r"C:\r\sub") }, ctl: OpCtl::default() });
    provider.submit(ProviderRequest::Open { tab: 2, path: p(r"C:\r\b.txt") });
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { tab: 2, id: 0, error: Some(_), report: None }));
    RELEASE_OP.store(true, Ordering::Release);
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { tab: 1, id: 5, error: None, report: Some(_) }));
}

static RELEASE_C: AtomicBool = AtomicBool::new(false);

struct GateShell;
impl Shell for GateShell {
    fn new() -> Result<Self, PlatformError> {
        Ok(GateShell)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl FileOps for GateShell {
    fn file_op(&mut self, op: &FileOp, job: &Job) -> OpOutcome {
        job.update(|p| p.stage = Stage::Running);
        while matches!(op, FileOp::Copy { dest, .. } if dest.as_bytes()[0] == b'C') && !RELEASE_C.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
        OpOutcome::default()
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

#[test]
fn transfers_to_one_volume_queue_and_others_run_alongside() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, GateShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    let copy = |dest: &str| FileOp::Copy { items: vec![p(r"E:\a.txt")], dest: p(dest) };
    let waiting = OpCtl::default();
    provider.submit(ProviderRequest::Op { tab: 1, id: 1, op: copy(r"C:\x"), ctl: OpCtl::default() });
    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), ProviderEvent::OpProgress { id: 1, progress: OpProgress { stage: Stage::Running, .. }, .. }));
    provider.submit(ProviderRequest::Op { tab: 1, id: 2, op: copy(r"c:\y"), ctl: waiting.clone() });
    assert!(matches!(next(), ProviderEvent::OpProgress { id: 2, progress: OpProgress { stage: Stage::Queued, .. }, .. }));
    provider.submit(ProviderRequest::Op { tab: 1, id: 3, op: copy(r"D:\z"), ctl: OpCtl::default() });
    assert!(matches!(next(), ProviderEvent::OpProgress { id: 3, progress: OpProgress { stage: Stage::Running, .. }, .. }));
    assert!(matches!(next(), ProviderEvent::OpDone { id: 3, error: None, .. }));
    waiting.cancel();
    assert!(matches!(next(), ProviderEvent::OpDone { id: 2, error: Some(e), .. } if e.kind == crate::PlatformErrorKind::Cancelled && e.message == CANCELLED));
    RELEASE_C.store(true, Ordering::Release);
    assert!(matches!(next(), ProviderEvent::OpDone { id: 1, error: None, .. }));
    provider.wait_idle(Duration::from_secs(5));
}

struct OverlappingShell;

impl Shell for OverlappingShell {
    fn new() -> Result<Self, PlatformError> {
        Ok(Self)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl FileOps for OverlappingShell {
    fn file_op(&mut self, op: &FileOp, job: &Job) -> OpOutcome {
        job.update(|p| p.stage = Stage::Running);
        if matches!(op, FileOp::Delete(_) | FileOp::Move { .. }) {
            let limit = Instant::now() + Duration::from_secs(5);
            while !job.cancelled() && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        OpOutcome::default()
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

#[test]
fn quick_renames_and_restores_wait_for_overlapping_operations_only() {
    for slow in [FileOp::Delete(vec![p(r"C:\project\tree")]), FileOp::Move { items: vec![p(r"C:\project\tree")], dest: p(r"C:\elsewhere") }] {
        let (tx, rx) = unbounded();
        let local = LocalProvider::new::<_, NoWatch, OverlappingShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
        let submit = |id, op, ctl| local.submit(ProviderRequest::Op { tab: 1, id, op, ctl });
        let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let release = OpCtl::default();
        submit(1, slow, release.clone());
        assert!(matches!(next(), ProviderEvent::OpProgress { id: 1, progress: OpProgress { stage: Stage::Running, .. }, .. }));

        let rename = |path| FileOp::Rename { item: p(path), name: b"renamed".to_vec() };
        submit(2, rename(r"c:\PROJECT\tree\child"), OpCtl::default());
        assert!(matches!(next(), ProviderEvent::OpProgress { id: 2, progress: OpProgress { stage: Stage::Queued, .. }, .. }));
        submit(3, FileOp::Restore(vec![(p(r"D:\bin\project"), p(r"C:\project"))]), OpCtl::default());
        assert!(matches!(next(), ProviderEvent::OpProgress { id: 3, progress: OpProgress { stage: Stage::Queued, .. }, .. }));
        submit(4, rename(r"C:\project-other\child"), OpCtl::default());
        assert!(matches!(next(), ProviderEvent::OpProgress { id: 4, progress: OpProgress { stage: Stage::Running, .. }, .. }));
        assert!(matches!(next(), ProviderEvent::OpDone { id: 4, error: None, .. }));

        release.cancel();
        assert!(matches!(next(), ProviderEvent::OpDone { id: 1, .. }));
        for id in [2, 3] {
            assert!(matches!(next(), ProviderEvent::OpProgress { id: seen, progress: OpProgress { stage: Stage::Running, .. }, .. } if seen == id));
            assert!(matches!(next(), ProviderEvent::OpDone { id: seen, error: None, .. } if seen == id));
        }
    }
}

#[derive(Default)]
struct Clip {
    files: Vec<FsPath>,
    cut: Option<u64>,
    ran: Vec<FileOp>,
    cleared: Option<u64>,
    content: bool,
    data: Option<crate::Pasted>,
}

impl FileOps for Clip {
    fn file_op(&mut self, op: &FileOp, _: &Job) -> OpOutcome {
        self.ran.push(op.clone());
        let items = match op {
            FileOp::Copy { items, dest } | FileOp::Move { items, dest } => items.iter().map(|i| (i.clone(), dest.join(i.file_name()))).collect(),
            _ => Vec::new(),
        };
        OpOutcome { items, error: None }
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        if self.files.is_empty() {
            return Err(PlatformError::new(-1, "no files"));
        }
        Ok((self.files.clone(), self.cut))
    }
    fn clear_clipboard(&mut self, cut: u64) {
        self.cleared = Some(cut);
    }
    fn clipboard_content(&mut self) -> bool {
        self.content
    }
    fn clipboard_data(&mut self, dest: &FsPath) -> Option<FileOp> {
        self.data.take()?.file(dest, |p| p.file_name() == b"Pasted image.png")
    }
}

#[test]
fn an_image_or_text_on_the_clipboard_is_pasted_as_a_new_file() {
    let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
    let mut clip = Clip { data: Some(crate::Pasted::Image(png.clone())), ..Default::default() };
    let (error, _) = run_op(&mut clip, FileOp::Paste { dest: p(r"C:\b") });
    let made = FileOp::NewFile { dir: p(r"C:\b"), name: b"Pasted image (2).png".to_vec(), template: flit_core::provider::Template::Data(png) };
    assert_eq!((error, clip.ran), (None, vec![made]), "a taken name gets a number");
    let mut clip = Clip { data: Some(crate::Pasted::Text("hello\r\n".into())), ..Default::default() };
    run_op(&mut clip, FileOp::Paste { dest: p(r"C:\b") });
    assert_eq!(clip.ran, [FileOp::NewFile { dir: p(r"C:\b"), name: b"Pasted text.txt".to_vec(), template: flit_core::provider::Template::Data(b"hello\r\n".to_vec()) }]);
}

#[test]
fn files_on_the_clipboard_win_over_its_text_and_blank_text_pastes_nothing() {
    let mut both = Clip { files: vec![p(r"C:\a\x.txt")], data: Some(crate::Pasted::Text(r"C:\a\x.txt".into())), ..Default::default() };
    run_op(&mut both, FileOp::Paste { dest: p(r"C:\b") });
    assert_eq!(both.ran, [FileOp::Copy { items: vec![p(r"C:\a\x.txt")], dest: p(r"C:\b") }]);
    let mut blank = Clip { data: Some(crate::Pasted::Text(" \r\n".into())), ..Default::default() };
    let (error, report) = run_op(&mut blank, FileOp::Paste { dest: p(r"C:\b") });
    assert!(error.is_some_and(|e| e.contains("no files")) && report.is_none() && blank.ran.is_empty());
    assert!(crate::Pasted::Image(b"GIF89a".to_vec()).file(&p(r"C:\b"), |_| false).is_none(), "only PNG data becomes an image file");
}

#[test]
fn paste_leaves_content_without_file_paths_to_the_platform() {
    let mut clip = Clip { content: true, ..Default::default() };
    let (error, report) = run_op(&mut clip, FileOp::Paste { dest: p(r"C:\b") });
    assert_eq!((error, report.map(|r| r.op)), (None, Some(FileOp::Paste { dest: p(r"C:\b") })));
    assert_eq!((clip.ran, clip.cleared), (vec![FileOp::Paste { dest: p(r"C:\b") }], None));
    let mut both = Clip { files: vec![p(r"C:\a\x.txt")], content: true, ..Default::default() };
    run_op(&mut both, FileOp::Paste { dest: p(r"C:\b") });
    assert_eq!(both.ran, [FileOp::Copy { items: vec![p(r"C:\a\x.txt")], dest: p(r"C:\b") }], "file paths win over other content");
}

#[test]
fn a_finished_move_clears_the_cut_it_pasted_and_not_a_newer_one() {
    let mut clip = Clip { files: vec![p(r"C:\a\big")], cut: Some(1), ..Default::default() };
    let (slow, first) = resolve_paste(&mut clip, FileOp::Paste { dest: p(r"D:\") }).unwrap();
    clip.files = vec![p(r"C:\a\other")];
    clip.cut = Some(2);
    resolve_paste(&mut clip, FileOp::Paste { dest: p(r"E:\") }).unwrap();
    let (error, ..) = perform(&mut clip, slow, first, &Job::detached(flit_core::provider::Resolve::Skip));
    assert_eq!((error, clip.cleared), (None, Some(1)));
}

#[test]
fn paste_resolves_the_clipboard_into_copy_or_move() {
    let files = vec![p(r"C:\a\x.txt"), p(r"C:\B\y.txt")];
    let mut cut = Clip { files: files.clone(), cut: Some(5), ..Default::default() };
    let (error, report) = run_op(&mut cut, FileOp::Paste { dest: p(r"C:\b") });
    let moved = FileOp::Move { items: vec![p(r"C:\a\x.txt")], dest: p(r"C:\b") };
    assert_eq!((error, report), (None, Some(OpReport::new(moved.clone(), vec![(p(r"C:\a\x.txt"), p(r"C:\b\x.txt"))]))));
    assert_eq!((cut.ran, cut.cleared), (vec![moved], Some(5)));

    let mut copy = Clip { files: files.clone(), ..Default::default() };
    let (_, report) = run_op(&mut copy, FileOp::Paste { dest: p(r"C:\b") });
    assert_eq!(report.unwrap().op, FileOp::Copy { items: files, dest: p(r"C:\b") });
    assert_eq!(copy.cleared, None);

    let mut here = Clip { files: vec![p(r"C:\b\z")], cut: Some(5), ..Default::default() };
    let (error, report) = run_op(&mut here, FileOp::Paste { dest: p(r"C:\b") });
    assert!(error.is_none() && report.unwrap().items.is_empty() && here.ran.is_empty());

    let (error, report) = run_op(&mut Clip::default(), FileOp::Paste { dest: p(r"C:\b") });
    assert_eq!((error.as_deref().map(|e| e.contains("no files")), report), (Some(true), None));
}

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct LogFs;
impl Fs for LogFs {
    fn read_dir(&self, dir: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        LOG.lock().unwrap().push(format!("list {}", dir.display()));
        Ok(())
    }
    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }
}

struct SlowLogWatch;
impl Watcher for SlowLogWatch {
    fn new(_: Sender<ProviderEvent>, _: Wake) -> Result<Self, PlatformError> {
        Ok(SlowLogWatch)
    }
    fn watch(&mut self, tab: TabId, gen: u64, dir: Option<&FsPath>) {
        std::thread::sleep(Duration::from_millis(30));
        LOG.lock().unwrap().push(match dir {
            Some(d) => format!("watch {tab} {gen} {}", d.display()),
            None => format!("stop {tab}"),
        });
    }
}

#[test]
fn watch_is_armed_before_the_listing_starts() {
    let (tx, _rx) = unbounded();
    let provider = LocalProvider::new::<_, SlowLogWatch, NoShell>(LogFs, 2, tx, Arc::new(|| {})).unwrap();
    let slot = Arc::new(SnapshotSlot::default());
    let cancel = GenToken::default();
    cancel.set(7);
    provider.submit(ProviderRequest::Watch { tab: 1, gen: 7, path: Some(p(r"C:\w")) });
    provider.submit(ProviderRequest::List { tab: 1, gen: 7, path: p(r"C:\w"), view: ViewSpec::default(), case: CaseMode::Insensitive, out: slot.clone(), cancel: cancel.clone() });
    while slot.take().is_none() {
        std::thread::yield_now();
    }
    provider.submit(ProviderRequest::Watch { tab: 1, gen: 7, path: None });
    let deadline = Instant::now() + Duration::from_secs(5);
    while LOG.lock().unwrap().len() < 3 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(*LOG.lock().unwrap(), [r"watch 1 7 C:\w", r"list C:\w", "stop 1"]);
}

#[test]
fn cancelled_list_publishes_nothing() {
    let slot = SnapshotSlot::default();
    let cancel = GenToken::default();
    cancel.set(2);
    list(&fs(), 1, &p(r"C:\r"), ViewSpec::default(), CaseMode::Insensitive, Arc::default(), &slot, &cancel, &(Arc::new(|| {}) as Wake), None);
    assert!(slot.take().is_none());
}

struct IniFs(AtomicUsize);
impl Fs for IniFs {
    fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        Ok(())
    }
    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }
    fn desktop_ini(&self, _: &FsPath) -> Option<flit_core::desktop_ini::DesktopIni> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Some(flit_core::desktop_ini::DesktopIni { icon: false, kind: FolderKind::Videos, name: None })
    }
}

#[test]
fn desktop_ini_is_read_only_for_listings_that_ask_for_the_folder_kind() {
    let fs = IniFs(AtomicUsize::new(0));
    let (slot, cancel, wake) = (SnapshotSlot::default(), GenToken::default(), Arc::new(|| {}) as Wake);
    cancel.set(4);
    list(&fs, 4, &p(r"C:\v"), ViewSpec::default(), CaseMode::Insensitive, Arc::default(), &slot, &cancel, &wake, None);
    assert_eq!((fs.0.load(Ordering::SeqCst), slot.kind(4)), (0, FolderKind::Unknown));
    slot.ask_kind(5);
    cancel.set(5);
    list(&fs, 5, &p(r"C:\v"), ViewSpec::default(), CaseMode::Insensitive, Arc::default(), &slot, &cancel, &wake, None);
    assert_eq!((fs.0.load(Ordering::SeqCst), slot.kind(5), slot.kind(4)), (1, FolderKind::Videos, FolderKind::Unknown));
}

#[test]
fn wsl_requests_map_to_unc() {
    let req = via_unc("Ubuntu", ProviderRequest::Open { tab: 1, path: FsPath::parse("/home/a:b").unwrap() }).unwrap();
    let ProviderRequest::Open { path, .. } = req else { panic!() };
    assert_eq!(path.display(), "\\\\wsl.localhost\\Ubuntu\\home\\a\u{F03A}b");
}

#[test]
fn unmappable_wsl_paths_never_reach_win32() {
    let bad = FsPath::parse_bytes(b"/tmp/\xFF").unwrap();
    assert!(via_unc("Ubuntu", ProviderRequest::Op { tab: 1, id: 1, op: FileOp::Trash(vec![bad.clone()]), ctl: OpCtl::default() }).is_none());
    let renamed = via_unc("Ubuntu", ProviderRequest::Op { tab: 1, id: 2, op: FileOp::Rename { item: FsPath::parse("/home/a:b").unwrap(), name: b"c".to_vec() }, ctl: OpCtl::default() });
    assert!(matches!(renamed, Some(ProviderRequest::Op { op: FileOp::Rename { item, .. }, .. }) if item.display() == "\\\\wsl.localhost\\Ubuntu\\home\\a\u{F03A}b"));
    let out = Arc::new(SnapshotSlot::default());
    let req = ProviderRequest::List { tab: 1, gen: 3, path: bad, view: ViewSpec::default(), case: CaseMode::Sensitive, out: out.clone(), cancel: GenToken::default() };
    assert!(via_unc("Ubuntu", req).is_none());
    let snap = out.take().unwrap();
    assert!(snap.done && snap.error.is_some() && snap.gen == 3);
}

struct LinkShell;
impl Shell for LinkShell {
    fn new() -> Result<Self, PlatformError> {
        Ok(LinkShell)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, path: &FsPath) -> Result<(), PlatformError> {
        Err(PlatformError::new(1, format!("opened {}", path.display())))
    }
    fn launch(&mut self, launch: &Launch) -> Result<(), PlatformError> {
        Err(PlatformError::new(2, format!("{launch:?}")))
    }
    fn shortcut_folder(&mut self, link: &FsPath) -> Option<FsPath> {
        match link.as_bytes() {
            b"/home/u/Docs.desktop" => Some(p("/home/u/Documents")),
            b => b.ends_with(b"docs.LNK").then(|| p(r"D:\docs")),
        }
    }
    fn needs_exec_bit(&mut self, path: &FsPath) -> bool {
        path.as_bytes().ends_with(b"untrusted.desktop")
    }
    fn unlock(&mut self, device: &FsPath, passphrase: &str) -> Result<FsPath, PlatformError> {
        match passphrase {
            "right" => Ok(p("/media/u/vault")),
            "wrong" => Err(PlatformError::new(-1, format!("Cannot unlock {}: The passphrase is wrong", device.display())).wrong_passphrase()),
            _ => Err(PlatformError::new(16, format!("Cannot unlock {}: The drive is in use", device.display()))),
        }
    }
    fn open_ask(&mut self, path: &FsPath) -> Option<flit_core::provider::OpenAsk> {
        path.as_bytes().ends_with(b".sh").then_some(flit_core::provider::OpenAsk::Script)
    }
}
impl FileOps for LinkShell {
    fn file_op(&mut self, _: &FileOp, _: &Job) -> OpOutcome {
        OpOutcome::default()
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

#[test]
fn shortcuts_to_folders_navigate_and_launches_reach_the_shell() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, LinkShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let error = |e: ProviderEvent| match e {
        ProviderEvent::OpDone { error: Some(e), .. } => e.message,
        e => panic!("{e:?}"),
    };
    provider.submit(ProviderRequest::Open { tab: 3, path: p(r"C:\r\docs.LNK") });
    assert_eq!(next(), ProviderEvent::Navigate { tab: 3, path: p(r"D:\docs") });
    provider.submit(ProviderRequest::Open { tab: 3, path: p(r"C:\r\app.lnk") });
    assert!(error(next()).starts_with(r"opened C:\r\app.lnk"));
    provider.submit(ProviderRequest::Open { tab: 3, path: p(r"C:\r\lnk") });
    assert!(error(next()).starts_with(r"opened C:\r\lnk"));
    provider.submit(ProviderRequest::Launch { tab: 3, launch: Launch::Terminal { dirs: vec![p(r"C:\r")], admin: false } });
    assert!(error(next()).starts_with("Terminal"));
}

#[test]
fn a_wrong_passphrase_comes_back_as_its_own_event_and_other_unlock_errors_as_failures() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, LinkShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let unlock = |pass: &str| ProviderRequest::Launch { tab: 4, launch: Launch::Unlock { device: p("/dev/sdd2"), passphrase: flit_core::archive::Secret(pass.into()) } };
    provider.submit(unlock("wrong"));
    assert_eq!(next(), ProviderEvent::WrongPassphrase { tab: 4, device: p("/dev/sdd2") });
    provider.submit(unlock("busy"));
    assert!(matches!(next(), ProviderEvent::OpDone { tab: 4, id: 0, error: Some(e), report: None } if e.message.contains("in use")));
    provider.submit(unlock("right"));
    assert_eq!(next(), ProviderEvent::Navigate { tab: 4, path: p("/media/u/vault") });
}

struct SlowServerShell;
impl Shell for SlowServerShell {
    fn new() -> Result<Self, PlatformError> {
        Ok(SlowServerShell)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, path: &FsPath) -> Result<(), PlatformError> {
        Err(PlatformError::new(1, format!("opened {}", path.display())))
    }
    fn connect(&mut self, uri: &str) -> Result<FsPath, PlatformError> {
        std::thread::sleep(Duration::from_millis(800));
        match uri {
            "smb://nas/share" => Ok(p(r"C:\mnt\share")),
            _ => Err(PlatformError::new(3, format!("{uri} is not responding"))),
        }
    }
}
impl FileOps for SlowServerShell {
    fn file_op(&mut self, _: &FileOp, _: &Job) -> OpOutcome {
        OpOutcome::default()
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

#[test]
fn a_slow_server_connection_does_not_hold_up_opening_files() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, SlowServerShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    provider.submit(ProviderRequest::Launch { tab: 7, launch: Launch::ConnectServer("smb://nas/share".into()) });
    provider.submit(ProviderRequest::Launch { tab: 7, launch: Launch::ConnectServer("sftp://gone/".into()) });
    provider.submit(ProviderRequest::Open { tab: 7, path: p(r"C:\r\a.txt") });
    assert!(matches!(next(), ProviderEvent::OpDone { error: Some(e), .. } if e.message.starts_with(r"opened C:\r\a.txt")));
    let mut rest = [next(), next()];
    rest.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(rest[0], ProviderEvent::Navigate { tab: 7, path: p(r"C:\mnt\share") });
    assert!(matches!(&rest[1], ProviderEvent::OpDone { tab: 7, error: Some(e), .. } if e.message.contains("sftp://gone/ is not responding")));
}

struct LoginShell;
impl Shell for LoginShell {
    fn new() -> Result<Self, PlatformError> {
        Ok(LoginShell)
    }
    fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
        None
    }
    fn type_name(&mut self, _: &[u8]) -> Option<String> {
        None
    }
    fn open(&mut self, path: &FsPath) -> Result<(), PlatformError> {
        Err(PlatformError::new(1, format!("opened {}", path.display())))
    }
    fn connect_asking(&mut self, uri: &str, prompt: &MountPrompt) -> Result<Option<FsPath>, PlatformError> {
        let ask = flit_core::provider::LoginAsk { server: uri.into(), message: "Password".into(), user: "ann".into(), domain: String::new(), flags: flit_core::provider::ASK_PASSWORD };
        let (_, rx) = prompt.ask(flit_core::provider::MountAsk::Login(ask));
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(MountReply::Login { password, .. }) if password.as_str() == "s3cret" => Ok(Some(p(r"C:\mnt\share"))),
            Ok(MountReply::Cancel) => Ok(None),
            _ => Err(PlatformError::new(13, "login refused")),
        }
    }
}
impl FileOps for LoginShell {
    fn file_op(&mut self, _: &FileOp, _: &Job) -> OpOutcome {
        OpOutcome::default()
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

fn asked(rx: &crossbeam_channel::Receiver<ProviderEvent>) -> flit_core::provider::MountAnswer {
    match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        ProviderEvent::MountAsk { tab: 7, answer, .. } => answer,
        e => panic!("{e:?}"),
    }
}

#[test]
fn a_login_question_goes_to_the_tab_that_connected_and_its_answer_opens_the_share() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, LoginShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    provider.submit(ProviderRequest::Launch { tab: 7, launch: Launch::ConnectServer("smb://nas/share".into()) });
    let answer = asked(&rx);
    provider.submit(ProviderRequest::Open { tab: 7, path: p(r"C:\r\a.txt") });
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { error: Some(e), .. } if e.message.starts_with("opened")), "an open login form does not block opening files");
    answer.send(MountReply::Login { user: "ann".into(), domain: String::new(), password: flit_core::provider::Password::new("s3cret".into()), anonymous: false, remember: false });
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::Navigate { tab: 7, path: p(r"C:\mnt\share") });
}

#[test]
fn cancelling_the_login_neither_navigates_nor_reports_an_error() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, LoginShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    provider.submit(ProviderRequest::Launch { tab: 7, launch: Launch::ConnectServer("smb://nas/share".into()) });
    asked(&rx).send(MountReply::Cancel);
    assert!(rx.recv_timeout(Duration::from_millis(500)).is_err(), "a cancelled login is silent");
    provider.submit(ProviderRequest::Launch { tab: 7, launch: Launch::ConnectServer("smb://nas/share".into()) });
    drop(asked(&rx));
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { tab: 7, error: Some(e), .. } if e.message.contains("login refused")), "a form that went away without an answer is an error");
}

#[test]
fn a_shell_without_login_questions_connects_as_before() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, SlowServerShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    provider.submit(ProviderRequest::Launch { tab: 7, launch: Launch::ConnectServer("smb://nas/share".into()) });
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::Navigate { tab: 7, path: p(r"C:\mnt\share") });
}

#[test]
fn only_a_successful_requested_login_returns_an_address_to_save() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, LoginShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    let uri = "sftp://ann@192.168.1.8";
    let connect = || provider.submit(ProviderRequest::Launch { tab: 7, launch: Launch::ConnectAndSaveServer(uri.into()) });
    connect();
    asked(&rx).send(MountReply::Cancel);
    connect();
    drop(asked(&rx));
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { error: Some(e), .. } if e.message.contains("login refused")));
    connect();
    asked(&rx).send(MountReply::Login { user: "ann".into(), domain: String::new(), password: flit_core::provider::Password::new("s3cret".into()), anonymous: false, remember: false });
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::SavedServerConnected { tab: 7, address: uri.into(), path: p(r"C:\mnt\share") });
}

#[test]
fn launchers_to_folders_navigate_and_scripts_ask_before_opening() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, LinkShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let opened = |e: ProviderEvent| matches!(e, ProviderEvent::OpDone { error: Some(e), .. } if e.message.starts_with("opened "));
    provider.submit(ProviderRequest::Open { tab: 3, path: p("/home/u/Docs.desktop") });
    assert_eq!(next(), ProviderEvent::Navigate { tab: 3, path: p("/home/u/Documents") });
    provider.submit(ProviderRequest::Open { tab: 3, path: p("/home/u/untrusted.desktop") });
    assert_eq!(next(), ProviderEvent::NotExecutable { tab: 3, path: p("/home/u/untrusted.desktop") }, "a launcher that is not a folder link still passes the trust check");
    provider.submit(ProviderRequest::Open { tab: 3, path: p("/home/u/run.sh") });
    assert_eq!(next(), ProviderEvent::OpenAsk { tab: 3, path: p("/home/u/run.sh"), ask: flit_core::provider::OpenAsk::Script });
    provider.submit(ProviderRequest::Open { tab: 3, path: p("/home/u/app.desktop") });
    assert!(opened(next()), "a trusted launcher reaches the shell");
    provider.submit(ProviderRequest::Open { tab: 3, path: p("/home/u/notes.txt") });
    assert!(opened(next()), "ordinary files open without a question");
}

#[test]
fn wsl_launches_map_to_unc() {
    let launch = Launch::With { program: FsPath::parse("/bin/tool.exe").unwrap(), args: vec![FsPath::parse("/home/a").unwrap()] };
    let Some(ProviderRequest::Launch { launch: Launch::With { program, args }, .. }) = via_unc("Ubuntu", ProviderRequest::Launch { tab: 1, launch }) else { panic!() };
    assert_eq!(program.display(), r"\\wsl.localhost\Ubuntu\bin\tool.exe");
    assert_eq!(args[0].display(), r"\\wsl.localhost\Ubuntu\home\a");
}

#[test]
fn hash_requests_answer_on_their_own_thread() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    provider.submit(ProviderRequest::Hash { tab: 4, id: 9, file: p(r"C:\r\a.txt"), kinds: vec![HashKind::Sha256], ctl: OpCtl::default() });
    match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        ProviderEvent::Hashed { tab: 4, id: 9, result: Err(e) } => assert!(!e.is_empty() && !e.contains("not supported"), "the default hash reads the file: {e}"),
        e => panic!("{e:?}"),
    }
    let Some(ProviderRequest::Hash { file, .. }) = via_unc("Ubuntu", ProviderRequest::Hash { tab: 1, id: 2, file: FsPath::parse("/home/a.iso").unwrap(), kinds: Vec::new(), ctl: OpCtl::default() }) else { panic!() };
    assert_eq!(file.display(), r"\\wsl.localhost\Ubuntu\home\a.iso");
}

struct MountFs;
impl Fs for MountFs {
    fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        Ok(())
    }
    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }
    fn volume_key(&self, path: &FsPath) -> Vec<u8> {
        if path.as_bytes().starts_with(b"/media/usb") {
            b"usb".to_vec()
        } else {
            b"root".to_vec()
        }
    }
}

#[test]
fn transfer_queues_follow_the_volume_key() {
    let mv = |from: &str, to: &str| FileOp::Move { items: vec![p(from)], dest: p(to) };
    assert_eq!(transfer_volume(&MountFs, &FileOp::Copy { items: vec![p("/home/a")], dest: p("/media/usb/x") }), Some(b"usb".to_vec()));
    assert_eq!(transfer_volume(&MountFs, &mv("/home/a", "/tmp")), None, "a move inside one volume is a rename");
    assert_eq!(transfer_volume(&MountFs, &mv("/home/a", "/media/usb")), Some(b"usb".to_vec()));
    let mem = fs();
    assert_eq!(transfer_volume(&mem, &FileOp::Copy { items: vec![p(r"E:\a")], dest: p(r"C:\x") }), Some(br"c:\".to_vec()));
    assert_eq!(transfer_volume(&mem, &mv(r"C:\a", r"c:\b")), None);
}

#[test]
fn large_property_totals_saturate_at_cluster_and_selection_boundaries() {
    let root = p(r"C:\r\huge");
    let fs = MemFs(HashMap::from([(root.as_bytes().to_vec(), vec![("a", false, u64::MAX), ("b", false, 1)])]));
    let totals = measure(&fs, &[(root, None)], &|| true, &mut |_| {});
    assert_eq!((totals.size, totals.on_disk, totals.files), (u64::MAX, u64::MAX, 2));
}

#[test]
fn large_property_totals_preserve_the_unpacked_size() {
    let root = p(r"C:\r\huge.zip");
    let fs = MemFs(HashMap::from([(root.as_bytes().to_vec(), vec![("a", false, u64::MAX), ("b", false, 1)])]));
    let totals = measure(&fs, &[(root, None)], &|| true, &mut |_| {});
    assert_eq!((totals.size, totals.unpacked, totals.files), (0, u64::MAX, 2));
}

#[test]
fn large_property_totals_mark_the_folder_incomplete() {
    let root = p(r"C:\r\huge");
    let fs = MemFs(HashMap::from([(root.as_bytes().to_vec(), vec![("a", false, u64::MAX), ("b", false, 1)])]));
    assert_eq!(tree_stats(&fs, &root, &|| true), DirStats { size: u64::MAX, files: 2, folders: 0, partial: true });
}

#[test]
fn measure_counts_contents_rounds_to_clusters_and_keeps_archives_apart() {
    let mut m = fs();
    m.0.insert(p(r"C:\r\a.zip").as_bytes().to_vec(), vec![("in", true, 0), ("big", false, 1000)]);
    m.0.insert(p(r"C:\r\a.zip\in").as_bytes().to_vec(), vec![("small", false, 3)]);
    let mut reports = 0;
    let t = measure(&m, &[(p(r"C:\r\sub"), None), (p(r"C:\r\a.txt"), Some(7))], &|| true, &mut |_| reports += 1);
    assert_eq!((t.files, t.folders, t.size, t.on_disk, t.unpacked), (2, 1, 127, 128, 0));
    let t = measure(&m, &[(p(r"C:\r\a.zip"), Some(50)), (p(r"C:\r\a.zip"), None)], &|| true, &mut |_| {});
    assert_eq!((t.files, t.folders, t.size, t.on_disk, t.unpacked), (2, 1, 50, 52, 1003));
    let t = measure(&m, &[(p(r"C:\r\sub"), None)], &|| false, &mut |_| {});
    assert_eq!((t.files, t.folders), (0, 0));
    let t = measure(&m, &[(p(r"C:\r\a.txt"), None)], &|| true, &mut |_| {});
    assert_eq!((t.files, t.folders, t.size, t.on_disk), (0, 0, 7, 8), "a file of unknown size is looked up in its folder");
    let t = measure(&m, &[(p(r"C:\r\gone.txt"), None)], &|| true, &mut |_| {});
    assert_eq!((t.size, t.on_disk), (0, 0));
    let Some(ProviderRequest::Measure { items, .. }) = via_unc("Ubuntu", ProviderRequest::Measure { tab: 1, id: 2, items: vec![(FsPath::parse("/home").unwrap(), None)], ctl: OpCtl::default() }) else { panic!() };
    assert!(items[0].0.display().starts_with(r"\\wsl"));
}
struct HangFs(Mutex<Option<crossbeam_channel::Receiver<()>>>);
impl Fs for HangFs {
    fn read_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        if self.remote(dir) {
            let gate = self.0.lock().unwrap().clone();
            if let Some(gate) = gate {
                let _ = gate.recv();
            }
        }
        out.push(b"x", Meta::default());
        Ok(())
    }
    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }
    fn remote(&self, path: &FsPath) -> bool {
        path.kind() == flit_core::path::PathKind::Unc
    }
}

fn request(tab: TabId, path: &str, slot: &Arc<SnapshotSlot>, cancel: &GenToken) -> ProviderRequest {
    ProviderRequest::List { tab, gen: 1, path: p(path), view: ViewSpec::default(), case: CaseMode::Insensitive, out: slot.clone(), cancel: cancel.clone() }
}

fn wait_for(slot: &SnapshotSlot) -> Arc<DirSnapshot> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(s) = slot.take().filter(|s| s.done) {
            return s;
        }
        assert!(Instant::now() < deadline, "no listing");
        std::thread::yield_now();
    }
}

#[test]
fn unc_and_shell_listings_bypass_blocked_local_reads_after_navigation() {
    struct BlockLocal(Sender<()>, crossbeam_channel::Receiver<()>);
    impl Fs for BlockLocal {
        fn read_dir(&self, path: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            if path.kind() == PathKind::Drive {
                self.0.send(()).unwrap();
                let _ = self.1.recv();
            }
            out.push(b"ready", Meta::default());
            Ok(())
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
        fn remote(&self, path: &FsPath) -> bool {
            matches!(path.kind(), PathKind::Unc | PathKind::Shell)
        }
    }
    let (release, gate) = bounded(0);
    let (entered, blocked) = unbounded();
    let (events, _) = unbounded();
    let (wake, woke) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(
        BlockLocal(entered, gate),
        4,
        events,
        Arc::new(move || {
            let _ = wake.send(());
        }),
    )
    .unwrap();
    let cancel = GenToken::default();
    cancel.set(1);
    for tab in 1..=4 {
        provider.submit(request(tab, r"C:\blocked", &Arc::default(), &cancel));
    }
    for _ in 0..4 {
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    cancel.set(2);
    let slots = [Arc::new(SnapshotSlot::default()), Arc::new(SnapshotSlot::default())];
    for (tab, path, out) in [(1, p(r"\\srv\share"), &slots[0]), (2, FsPath::network(), &slots[1])] {
        provider.submit(ProviderRequest::List { tab, gen: 2, path, view: ViewSpec::default(), case: CaseMode::Insensitive, out: out.clone(), cancel: cancel.clone() });
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut ready = [false; 2];
    while !ready.iter().all(|&r| r) && woke.recv_deadline(deadline).is_ok() {
        for (r, slot) in ready.iter_mut().zip(&slots) {
            *r |= slot.take().is_some_and(|s| s.done && s.listing.len() == 1 && s.listing.name(0) == b"ready");
        }
    }
    drop(release);
    assert_eq!(ready, [true, true]);
}

#[test]
fn a_hanging_share_never_blocks_local_listings() {
    let (release, gate) = bounded::<()>(0);
    let (tx, _rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(HangFs(Mutex::new(Some(gate))), 1, tx, Arc::new(|| {})).unwrap();
    let (remote, local, cancel) = (Arc::new(SnapshotSlot::default()), Arc::new(SnapshotSlot::default()), GenToken::default());
    cancel.set(1);
    provider.submit(request(1, r"\\srv\share", &remote, &cancel));
    provider.submit(request(2, r"C:\here", &local, &cancel));
    assert_eq!(wait_for(&local).listing.len(), 1);
    assert!(remote.take().is_none());
    drop(release);
    assert_eq!(wait_for(&remote).listing.len(), 1);
}

#[test]
fn slow_network_discovery_publishes_to_the_ui_while_local_folders_stay_available() {
    struct SlowDiscovery(crossbeam_channel::Receiver<()>);

    impl Fs for SlowDiscovery {
        fn read_dir(&self, path: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            if self.remote(path) {
                let dir = Meta { attrs: attr::DIR, ..Default::default() };
                out.push(b"smb://nas/", dir);
                if out.batch_done() && self.0.recv().is_ok() {
                    out.push(b"sftp://nas/", dir);
                }
            } else {
                out.push(b"local", Meta::default());
            }
            Ok(())
        }

        fn remote(&self, path: &FsPath) -> bool {
            path.is_network()
        }

        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
    }

    use flit_core::ui::{App, Effect, Persisted};
    let (release, gate) = bounded(0);
    let (events, _) = unbounded();
    let (wake, woke) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(
        SlowDiscovery(gate),
        1,
        events,
        Arc::new(move || {
            let _ = wake.send(());
        }),
    )
    .unwrap();
    let mut app = App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (1000, 700), Instant::now());
    app.set_caps(flit_core::caps::Caps { unix_paths: true });
    app.drain_effects().for_each(drop);
    assert!(app.run_action("nav.network", Instant::now()));
    for effect in app.drain_effects() {
        if let Effect::Provider { req, .. } = effect {
            provider.submit(req);
        }
    }
    woke.recv_timeout(Duration::from_secs(5)).expect("the first network batch wakes the UI");
    app.poll();
    assert_eq!(app.tab().rows(), 1);
    let (local, cancel) = (Arc::new(SnapshotSlot::default()), GenToken::default());
    cancel.set(1);
    provider.submit(request(2, r"C:\here", &local, &cancel));
    assert_eq!(wait_for(&local).listing.name(0), b"local");
    release.send_timeout((), Duration::from_secs(5)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.tab().rows() < 2 {
        woke.recv_deadline(deadline).expect("the finished network list wakes the UI");
        app.poll();
    }
    assert_eq!(app.tab().rows(), 2);
}

#[test]
fn rejected_remote_workers_report_a_terminal_listing_instead_of_waiting() {
    let (events, _) = unbounded();
    let (wake, woke) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(
        fs(),
        1,
        events,
        Arc::new(move || {
            let _ = wake.send(());
        }),
    )
    .unwrap();
    for rejected in ["flit-fs-remote", "flit-fs-remote-watchdog"] {
        let (slot, cancel) = (Arc::new(SnapshotSlot::default()), GenToken::default());
        cancel.set(1);
        REFUSE_THREAD.set(rejected);
        provider.submit(request(1, r"\\srv\share", &slot, &cancel));
        REFUSE_THREAD.set("");
        woke.recv_timeout(Duration::from_secs(2)).unwrap();
        let snapshot = slot.take().unwrap();
        assert!(snapshot.done && snapshot.error.is_some());
        assert_eq!(snapshot.gen, 1);
    }
}

thread_local! {
    pub(super) static REFUSE_THREAD: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

#[cfg(panic = "unwind")]
#[test]
fn remote_worker_lost_before_first_response_wakes_the_caller() {
    struct LostWorker;
    impl Fs for LostWorker {
        fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            std::panic::resume_unwind(Box::new("remote worker exited"));
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
    }
    let (events, _) = unbounded();
    let (wake, woke) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(
        LostWorker,
        1,
        events,
        Arc::new(move || {
            let _ = wake.send(());
        }),
    )
    .unwrap();
    let (slot, cancel) = (Arc::new(SnapshotSlot::default()), GenToken::default());
    cancel.set(1);
    provider.submit(request(1, r"\\srv\share", &slot, &cancel));
    woke.recv_timeout(Duration::from_secs(2)).unwrap();
    let snapshot = slot.take().unwrap();
    assert!(snapshot.done && snapshot.error.is_some());
}

#[test]
fn a_silent_share_reports_not_responding_until_it_answers() {
    let (release, gate) = bounded::<()>(0);
    let fs: Arc<dyn Fs> = Arc::new(HangFs(Mutex::new(Some(gate))));
    let (slot, cancel) = (Arc::new(SnapshotSlot::default()), GenToken::default());
    cancel.set(1);
    let (watch, _) = unbounded();
    let job = ListJob { tab: 1, gen: 1, path: p(r"\\srv\share"), view: ViewSpec::default(), case: CaseMode::Insensitive, out: slot.clone(), cancel: cancel.clone(), watch: None, tags: Arc::default(), picker_mime: None };
    list_remote(fs, job, watch, Arc::new(|| {}), Duration::from_millis(50)).unwrap();
    let late = wait_for(&slot);
    assert_eq!(late.error, Some(FsError::not_responding()));
    drop(release);
    let answer = wait_for(&slot);
    assert_eq!((answer.error.clone(), answer.listing.len()), (None, 1));
}

#[test]
fn a_deep_listing_walks_every_subfolder_and_marks_nested_items_with_their_folder() {
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(fs(), 2, tx, Arc::new(|| {})).unwrap();
    let slot = Arc::new(SnapshotSlot::default());
    let cancel = GenToken::default();
    cancel.set(5);
    let view = ViewSpec { deep: true, ..ViewSpec::default() };
    provider.submit(ProviderRequest::List { tab: 1, gen: 5, path: p(r"C:\r"), view, case: CaseMode::Insensitive, out: slot.clone(), cancel: cancel.clone() });
    let snap = loop {
        if let Some(s) = slot.take().filter(|s| s.done) {
            break s;
        }
        std::thread::yield_now();
    };
    let l = &snap.listing;
    let mut found: Vec<(String, String)> = (0..l.len() as u32).map(|i| (String::from_utf8_lossy(l.folder(i)).into_owned(), String::from_utf8_lossy(l.name(i)).into_owned())).collect();
    found.sort();
    let want = [("", "a.txt"), ("", "b.txt"), ("", "c"), ("", "d"), ("", "sub"), ("sub", "deep"), ("sub", "x"), (r"sub\deep", "y")];
    assert_eq!(found, want.map(|(f, n)| (f.to_owned(), n.to_owned())));
    assert_eq!((l.nested, snap.order.len()), (3, 8), "nested items are listed and sorted with the rest");
    let shallow = ViewSpec::default();
    assert_eq!((0..l.len() as u32).filter(|&i| flit_core::sort::visible(l, i, &shallow)).count(), 5, "without subfolders they hide");
    drop(rx);
}

#[test]
fn a_deep_listing_enters_hidden_folders_only_when_hidden_items_show() {
    struct HiddenFs(MemFs);
    impl Fs for HiddenFs {
        fn read_dir(&self, dir: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            self.0.read_dir(dir, out)?;
            for i in 0..out.listing.len() {
                let hidden = match out.listing.name(i as u32) {
                    b"hidden" => attr::HIDDEN,
                    b"system" => attr::HIDDEN | attr::SYSTEM,
                    _ => 0,
                };
                out.listing.entries[i].attrs |= hidden;
            }
            Ok(())
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
        fn cluster_size(&self, _: &FsPath) -> u64 {
            4
        }
    }
    let folders = ["", r"\sub", r"\hidden", r"\system", r"\.dot", r"\sub\hidden"];
    let inner = |k: usize| match k {
        0 => vec![("sub", true, 0), ("hidden", true, 0), ("system", true, 0), (".dot", true, 0)],
        1 => vec![("hidden", true, 0), ("s.txt", false, 1)],
        _ => vec![("in.txt", false, 1)],
    };
    let fs = HiddenFs(MemFs(folders.iter().enumerate().map(|(k, f)| (p(&format!(r"C:\r{f}")).as_bytes().to_vec(), inner(k))).collect()));
    let read = |show_hidden, show_system, hide_dotfiles| {
        let mut go = |_: &ListingBuilder<'_>| true;
        let mut b = ListingBuilder::new(CaseMode::Insensitive, &mut go);
        fs.read_dir(&p(r"C:\r"), &mut b).unwrap();
        fs.read_deep(&p(r"C:\r"), &mut b, &ViewSpec { deep: true, show_hidden, show_system, hide_dotfiles, ..ViewSpec::default() }, &|| true);
        let l = &b.listing;
        let mut found: Vec<String> = (0..l.len() as u32).filter(|&i| !l.folder(i).is_empty()).map(|i| String::from_utf8_lossy(l.folder(i)).into_owned()).collect();
        found.sort();
        found.dedup();
        found
    };
    assert_eq!(read(false, false, true), ["sub"]);
    assert_eq!(read(false, false, false), [".dot", "sub"]);
    assert_eq!(read(true, false, true), ["hidden", "sub", r"sub\hidden"]);
    assert_eq!(read(true, true, false), [".dot", "hidden", "sub", r"sub\hidden", "system"]);
}

#[test]
fn paste_shortcut_links_the_clipboard_items_into_the_folder() {
    let files = vec![p(r"C:\a\x.txt"), p(r"C:\a\y")];
    let mut clip = Clip { files: files.clone(), cut: Some(5), ..Default::default() };
    let (error, _) = run_op(&mut clip, FileOp::PasteLink { dest: p(r"C:\b") });
    assert!(error.is_none());
    assert_eq!((clip.ran, clip.cleared), (vec![FileOp::Link { items: files, dest: p(r"C:\b") }], None), "a cut clipboard stays as it is");
    let (error, report) = run_op(&mut Clip::default(), FileOp::PasteLink { dest: p(r"C:\b") });
    assert!(error.is_some() && report.is_none());
}

#[test]
fn typed_paste_links_use_the_same_queue_and_do_not_clear_a_cut_clipboard() {
    for kind in [flit_core::provider::LinkKind::Symbolic, flit_core::provider::LinkKind::Junction, flit_core::provider::LinkKind::Hard] {
        let files = vec![p(r"C:\a\x.txt")];
        let mut clip = Clip { files: files.clone(), cut: Some(5), ..Default::default() };
        let (error, report) = run_op(&mut clip, FileOp::PasteLinkAs { dest: p(r"C:\b"), kind });
        let expected = FileOp::LinkAs { items: files, dest: p(r"C:\b"), kind };
        assert!(error.is_none());
        assert_eq!(clip.ran.as_slice(), std::slice::from_ref(&expected));
        assert_eq!(report.unwrap().op, expected);
        assert_eq!(clip.cleared, None);
        let (error, report) = run_op(&mut Clip::default(), FileOp::PasteLinkAs { dest: p(r"C:\b"), kind });
        assert!(error.is_some() && report.is_none());
    }
}

#[test]
fn open_containing_path_reveals_the_real_location() {
    let dir = std::env::temp_dir().join(format!("flit-platform-reveal-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("inner")).unwrap();
    std::fs::write(dir.join("inner").join("f.txt"), b"x").unwrap();
    let roundabout = dir.join("inner").join("..").join("inner").join("f.txt");
    let item = FsPath::parse(roundabout.to_str().unwrap()).unwrap();
    let expected = FsPath::parse(dir.canonicalize().unwrap().join("inner").join("f.txt").to_str().unwrap().trim_start_matches(r"\?\")).unwrap();
    assert_eq!(real_path(&mut LinkShell, &item), Some(expected.clone()));
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, LinkShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    provider.submit(ProviderRequest::Launch { tab: 5, launch: Launch::Reveal { item, new_tab: true } });
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::Reveal { tab: 5, path: expected, new_tab: true });
    let gone = FsPath::parse(dir.join("missing.txt").to_str().unwrap()).unwrap();
    provider.submit(ProviderRequest::Launch { tab: 5, launch: Launch::Reveal { item: gone, new_tab: false } });
    assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ProviderEvent::OpDone { error: Some(_), .. }));
    std::fs::remove_dir_all(&dir).unwrap();
}

struct StuckBin;
impl FileOps for StuckBin {
    fn file_op(&mut self, op: &FileOp, _: &Job) -> OpOutcome {
        let FileOp::Trash(items) = op else { return OpOutcome::default() };
        let error = PlatformError::new(-1, "Cannot move to the Trash").untrashable(items[1..].to_vec());
        OpOutcome { items: vec![(items[0].clone(), p(r"C:\bin\a"))], error: Some(error) }
    }
    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::new(-1, "empty"))
    }
    fn clear_clipboard(&mut self, _cut: u64) {}
}

#[test]
fn untrashable_items_reach_the_core_just_before_the_operation_ends() {
    let trash = FileOp::Trash(vec![p(r"C:\r\a"), p(r"C:\r\b"), p(r"C:\r\c")]);
    let finished = perform(&mut StuckBin, trash, None, &Job::detached(flit_core::provider::Resolve::Skip));
    assert_eq!(finished.2, vec![p(r"C:\r\b"), p(r"C:\r\c")]);
    let (tx, rx) = unbounded();
    Reply { tab: 7, id: 2, events: tx, wake: Arc::new(|| {}) }.finish(finished);
    assert_eq!(rx.try_recv().unwrap(), ProviderEvent::Untrashable { tab: 7, id: 2, items: vec![p(r"C:\r\b"), p(r"C:\r\c")] });
    assert!(matches!(rx.try_recv().unwrap(), ProviderEvent::OpDone { tab: 7, id: 2, error: Some(_), report: Some(r) } if r.items.len() == 1));
    assert!(perform(&mut StuckBin, FileOp::Delete(vec![p(r"C:\r\a")]), None, &Job::detached(flit_core::provider::Resolve::Skip)).2.is_empty());
}

struct LabelFs;
impl Fs for LabelFs {
    fn read_dir(&self, _: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        for (n, attrs) in [("Downloads", attr::DIR | attr::READONLY), ("Documents", attr::DIR | attr::READONLY), ("Archive", attr::DIR)] {
            out.push(n.as_bytes(), flit_core::Meta { attrs, ..Default::default() });
        }
        out.batch_done();
        Ok(())
    }
    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }
    fn localized_name(&self, dir: &FsPath) -> Option<String> {
        match dir.file_name() {
            b"Downloads" => Some("Загрузки".into()),
            b"Documents" => Some("Документы".into()),
            b"flit-label-root" => Some("Корень".into()),
            _ => None,
        }
    }
}

#[test]
fn localized_folder_names_label_sort_and_filter_while_real_names_stay() {
    let (slot, cancel, wake) = (SnapshotSlot::default(), GenToken::default(), Arc::new(|| {}) as Wake);
    cancel.set(1);
    let dir = p(r"C:\flit-label-root");
    list(&LabelFs, 1, &dir, ViewSpec::default(), CaseMode::Insensitive, Arc::default(), &slot, &cancel, &wake, None);
    let snap = slot.take().unwrap();
    let l = &snap.listing;
    let shown: Vec<&str> = snap.order.iter().map(|&i| std::str::from_utf8(l.label(i)).unwrap()).collect();
    assert_eq!(shown, ["Archive", "Документы", "Загрузки"], "sorted by the shown name");
    let real: Vec<&[u8]> = snap.order.iter().map(|&i| l.name(i)).collect();
    assert_eq!(real, [&b"Archive"[..], b"Documents", b"Downloads"]);
    let mut f = flit_core::filter::NameFilter::new("загр").unwrap();
    f.sync(l, &snap.order);
    assert_eq!((0..l.len() as u32).filter(|&i| f.matched(i)).map(|i| l.name(i)).collect::<Vec<_>>(), [&b"Downloads"[..]]);
    assert_eq!(desktop_ini::label(&dir).as_deref(), Some("Корень"));
    assert_eq!(desktop_ini::label(&dir.join(b"Documents")).as_deref(), Some("Документы"));
    assert_eq!(Location::Local(dir.join(b"Documents")).crumbs().last().unwrap().0, "Документы");
}

static LABELS_WANTED: Mutex<Vec<bool>> = Mutex::new(Vec::new());

struct DisplayLabelFs;
impl Fs for DisplayLabelFs {
    fn read_dir(&self, _: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
        LABELS_WANTED.lock().unwrap().push(out.wants_labels());
        Ok(())
    }
    fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
        None
    }
}

#[test]
fn folder_listings_ask_the_file_system_for_display_labels() {
    let slot = SnapshotSlot::default();
    let cancel = GenToken::default();
    cancel.set(1);
    list(&DisplayLabelFs, 1, &p(r"C:\labels"), ViewSpec::default(), CaseMode::Insensitive, Arc::default(), &slot, &cancel, &(Arc::new(|| {}) as Wake), None);
    assert_eq!(*LABELS_WANTED.lock().unwrap(), [true]);
}

#[test]
fn file_picker_listing_classifies_files_only_when_requested() {
    let wake: Wake = Arc::new(|| {});
    let case = CaseMode::Insensitive;
    let view = ViewSpec::default();
    let slot = SnapshotSlot::default();
    let cancel = GenToken::default();
    let dir = p(r"C:\r");
    cancel.set(1);
    let classify = |path: &FsPath| {
        assert_ne!(path.file_name(), b"sub", "the picker must not probe directories");
        (path.file_name() == b"b.txt").then(|| vec!["text/plain".into()].into())
    };
    list(&fs(), 1, &dir, view, case, Arc::default(), &slot, &cancel, &wake, Some(classify));
    let listed = slot.take().unwrap();
    assert!(listed.done);
    assert_eq!(listed.listing.name(0), b"b.txt");
    assert_eq!(listed.listing.picker_mime[&0].as_ref(), ["text/plain"]);
    assert_eq!(listed.listing.picker_mime.len(), 1);
    list(&fs(), 1, &dir, view, case, Arc::default(), &slot, &cancel, &wake, None);
    assert!(slot.take().unwrap().listing.picker_mime.is_empty());
}

#[test]
fn undoing_a_deduplication_keeps_its_own_identity_checks() {
    use flit_core::provider::DedupBackup;
    use flit_core::tags::FileKey;
    use flit_core::undo::{self, Step};
    let job = Job::detached(flit_core::provider::Resolve::Skip);
    let fs = crate::replay::FileSystem { stamp: |_| Err(std::io::ErrorKind::NotFound.into()), children: |_| Ok(Vec::new()), mounted: |_, same_device| Ok(!same_device) };
    let (keep, target, trash) = (FsPath::parse("/data/keep.bin").unwrap(), FsPath::parse("/data/copy.bin").unwrap(), FsPath::parse("/trash/files/copy.bin").unwrap());
    let backup = DedupBackup { target: target.clone(), trash, linked: FileKey { volume: 1, id: 2 }, saved: FileKey { volume: 1, id: 3 } };
    let op = FileOp::Dedup { keep: keep.clone(), candidates: vec![target.clone()], backups: vec![backup.clone()] };
    let report = crate::replay::report(op, vec![(target.clone(), target)], Some(fs), &job);
    assert_eq!(report.undo.checked, None);
    assert_eq!(undo::inverse(&report), Some(Step::Run(FileOp::RestoreDedup { keep, backups: vec![backup] })));
}

#[test]
fn bin_review_watches_without_a_listing_and_coalesces_bursts() {
    struct BinWatch(Sender<ProviderEvent>);
    impl Watcher for BinWatch {
        fn new(events: Sender<ProviderEvent>, _: Wake) -> Result<Self, PlatformError> {
            Ok(Self(events))
        }
        fn watch(&mut self, tab: TabId, gen: u64, path: Option<&FsPath>) {
            assert_eq!(path, Some(&FsPath::recycle_bin()));
            self.0.send(ProviderEvent::Rescan { tab, gen }).unwrap();
        }
    }
    let (tx, rx) = unbounded();
    let local = LocalProvider::new::<_, BinWatch, NoShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    local.watch_bin();
    let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(next(), ProviderEvent::Rescan { tab: LocalProvider::BIN_WATCH, gen: 1 }));
    for _ in 0..50 {
        local.bin_changed();
    }
    assert!(matches!(next(), ProviderEvent::Rescan { tab: LocalProvider::BIN_WATCH, gen: 2 }));
    assert!(matches!(next(), ProviderEvent::Rescan { tab: LocalProvider::BIN_WATCH, gen: 0 }));
    assert!(rx.recv_timeout(Duration::from_millis(240)).is_err());
}

#[test]
fn cancelling_size_classification_stops_volume_probes_and_skipped_replies() {
    struct Probes {
        cancel: GenToken,
        calls: AtomicUsize,
    }

    impl Fs for Probes {
        fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            panic!("cancelled job started a walk")
        }

        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.cancel.set(2);
            Some(true)
        }
    }

    let fs = Probes { cancel: GenToken::default(), calls: AtomicUsize::default() };
    let (tx, rx) = unbounded();
    let wakes = Arc::new(AtomicUsize::default());
    let count = wakes.clone();
    let wake: Wake = Arc::new(move || {
        count.fetch_add(1, Ordering::Relaxed);
    });
    for _ in 0..100 {
        fs.cancel.set(1);
        let items = (0..256).map(|i| (i, format!("dir{i}").into_bytes())).collect();
        let job = SizesJob { tab: 1, gen: 1, dir: p(r"C:\root"), items, cancel: fs.cancel.clone(), allowed: [true, false, false] };
        run_sizes(&fs, job, &tx, &wake, &Progress::default());
    }
    assert_eq!((fs.calls.load(Ordering::Relaxed), rx.len(), wakes.load(Ordering::Relaxed)), (100, 0, 0));
}

#[test]
fn listing_submission_keeps_filesystem_probes_off_the_caller() {
    struct Probed(std::thread::ThreadId, Arc<AtomicUsize>);
    impl Fs for Probed {
        fn remote(&self, _: &FsPath) -> bool {
            if std::thread::current().id() == self.0 {
                self.1.fetch_add(1, Ordering::Relaxed);
            }
            false
        }
        fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            Ok(())
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
    }

    let calls = Arc::new(AtomicUsize::default());
    let fs = Probed(std::thread::current().id(), calls.clone());
    let (tx, _rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, NoShell>(fs, 1, tx, Arc::new(|| {})).unwrap();
    let (slot, cancel) = (Arc::new(SnapshotSlot::default()), GenToken::default());
    cancel.set(1);
    for _ in 0..100 {
        provider.submit(request(1, "/data", &slot, &cancel));
        assert!(wait_for(&slot).done);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn unrestricted_sizes_skip_media_probes() {
    struct Probes(AtomicUsize);
    impl Fs for Probes {
        fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            unreachable!()
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            self.0.fetch_add(1, Ordering::Relaxed);
            None
        }
        fn dir_sizes(&self, _: &FsPath, items: &[(u32, Vec<u8>)], _: &(dyn Fn() -> bool + Sync), report: &(dyn Fn(u32, DirStats) + Sync)) {
            for (i, _) in items {
                report(*i, DirStats::default());
            }
        }
    }

    let fs = Probes(AtomicUsize::default());
    let cancel = GenToken::default();
    cancel.set(1);
    let items = (0..256).map(|i| (i, format!("dir{i}").into_bytes())).collect();
    let job = SizesJob { tab: 1, gen: 1, dir: p(r"C:\root"), items, cancel, allowed: [true; 3] };
    let (tx, rx) = unbounded();
    let wake: Wake = Arc::new(|| {});
    run_sizes(&fs, job, &tx, &wake, &Progress::default());
    assert_eq!(rx.len(), 256);
    assert_eq!(fs.0.load(Ordering::Relaxed), 0);
}

#[test]
fn leaving_a_folder_stops_localized_name_lookups() {
    struct Labels(GenToken, AtomicUsize);
    impl Fs for Labels {
        fn read_dir(&self, _: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            for i in 0..LABEL_CANDIDATES {
                out.push(format!("probe{i}").as_bytes(), Meta { attrs: attr::DIR | attr::READONLY, ..Default::default() });
            }
            Ok(())
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
        fn localized_name(&self, _: &FsPath) -> Option<String> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.set(2);
            None
        }
    }

    let fs = Labels(GenToken::default(), AtomicUsize::default());
    let wake: Wake = Arc::new(|| panic!("obsolete snapshot"));
    let slot = SnapshotSlot::default();
    fs.0.set(1);
    list(&fs, 1, &p(r"C:\"), ViewSpec::default(), CaseMode::Insensitive, Arc::default(), &slot, &fs.0, &wake, None);
    assert!(slot.take().is_none());
    assert_eq!(fs.1.load(Ordering::Relaxed), 1);
}

thread_local! {
    pub(super) static DELAY_TIMEOUT: std::cell::Cell<Option<(Sender<()>, crossbeam_channel::Receiver<()>)>> = const { std::cell::Cell::new(None) };
}

fn remote_test_job() -> ListJob {
    let cancel = GenToken::default();
    cancel.set(1);
    ListJob { tab: 1, gen: 1, path: p(r"\\srv\share"), view: ViewSpec::default(), case: CaseMode::Insensitive, out: Arc::default(), cancel, watch: None, tags: Arc::default(), picker_mime: None }
}

#[test]
fn timeout_cannot_replace_a_completed_remote_listing() {
    let (release, gate) = bounded(1);
    let fs = Arc::new(HangFs(Mutex::new(Some(gate))));
    let (started, waiting) = bounded(1);
    let (resume, paused) = bounded(1);
    DELAY_TIMEOUT.set(Some((started, paused)));
    let (watch, _) = unbounded();
    let (wake, woke) = unbounded();
    let job = remote_test_job();
    let slot = job.out.clone();
    list_remote(fs, job, watch, Arc::new(move || wake.send(()).unwrap()), Duration::from_millis(10)).unwrap();
    let limit = Duration::from_secs(5);
    waiting.recv_timeout(limit).unwrap();
    release.send(()).unwrap();
    woke.recv_timeout(limit).unwrap();
    resume.send(()).unwrap();
    assert_eq!(woke.recv_timeout(limit), Err(crossbeam_channel::RecvTimeoutError::Disconnected));
    let snap = slot.take().unwrap();
    assert!(snap.done && snap.error.is_none());
    assert_eq!(snap.listing.name(0), b"x");
}

#[cfg(panic = "unwind")]
#[test]
fn worker_lost_after_partial_results_preserves_the_visible_listing() {
    struct LostAfterBatch(crossbeam_channel::Receiver<()>);
    impl Fs for LostAfterBatch {
        fn read_dir(&self, _: &FsPath, out: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            out.push(b"shown", Meta::default());
            assert!(out.batch_done());
            self.0.recv_timeout(Duration::from_secs(5)).unwrap();
            std::panic::resume_unwind(Box::new("remote worker exited"));
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
    }
    let (release, gate) = bounded(1);
    let (watch, _) = unbounded();
    let (wake, woke) = unbounded();
    let job = remote_test_job();
    let slot = job.out.clone();
    list_remote(Arc::new(LostAfterBatch(gate)), job, watch, Arc::new(move || wake.send(()).unwrap()), REMOTE_TIMEOUT).unwrap();
    woke.recv_timeout(Duration::from_secs(5)).unwrap();
    let partial = slot.take().unwrap();
    assert!(!partial.done);
    assert_eq!(partial.listing.name(0), b"shown");
    release.send(()).unwrap();
    woke.recv_timeout(Duration::from_secs(5)).unwrap();
    let finished = slot.take().unwrap();
    assert!(finished.done && finished.error.is_some());
    assert_eq!(finished.listing.name(0), b"shown");
    assert_eq!(finished.order, partial.order);
}

#[test]
fn dropping_a_queued_operation_releases_both_path_and_activity() {
    let queue = Arc::new(PathQueue::default());
    let op = FileOp::Rename { item: FsPath::parse("/tmp/a").unwrap(), name: b"b".to_vec() };
    let job = Job::detached(flit_core::provider::Resolve::Skip);
    let (first, blocked) = queue.accept().reserve(&op, &job);
    assert!(!blocked);
    let (second, blocked) = queue.accept().reserve(&op, &job);
    assert!(blocked);
    assert_eq!(queue.active.load(Ordering::Acquire), 2);
    drop(first);
    assert_eq!(queue.active.load(Ordering::Acquire), 1);
    assert!(second.wait(&job));
    let (tx, rx) = unbounded();
    drop(rx);
    assert!(tx.send(second).is_err());
    assert_eq!(queue.active.load(Ordering::Acquire), 0);
    let (tx, rx) = unbounded();
    drop(rx);
    assert!(tx.send(OpMsg { tab: 1, id: 2, op, ctl: OpCtl::default(), active: queue.accept() }).is_err());
    assert_eq!(queue.active.load(Ordering::Acquire), 0);
    assert!(queue.pending.lock().unwrap().is_empty());
}

#[test]
fn wait_idle_includes_queued_operations_and_clipboard_resolution() {
    use std::sync::LazyLock;
    type Signal = (Sender<()>, crossbeam_channel::Receiver<()>);
    static READING: LazyLock<Signal> = LazyLock::new(|| bounded(1));
    static RELEASE: LazyLock<Signal> = LazyLock::new(|| bounded(1));

    struct SlowClipboard;
    impl Shell for SlowClipboard {
        fn new() -> Result<Self, PlatformError> {
            Ok(Self)
        }
        fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
            None
        }
        fn type_name(&mut self, _: &[u8]) -> Option<String> {
            None
        }
        fn open(&mut self, _: &FsPath) -> Result<(), PlatformError> {
            unreachable!()
        }
    }
    impl FileOps for SlowClipboard {
        fn file_op(&mut self, _: &FileOp, _: &Job) -> OpOutcome {
            OpOutcome::default()
        }
        fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
            READING.0.send(()).unwrap();
            RELEASE.1.recv_timeout(Duration::from_secs(5)).unwrap();
            Err(PlatformError::new(-1, "empty"))
        }
        fn clear_clipboard(&mut self, _cut: u64) {}
    }
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, SlowClipboard>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    provider.submit(ProviderRequest::Op { tab: 1, id: 1, op: FileOp::Paste { dest: p(r"C:\b") }, ctl: OpCtl::default() });
    READING.1.recv_timeout(Duration::from_secs(5)).unwrap();
    provider.submit(ProviderRequest::Op { tab: 1, id: 2, op: FileOp::Trash(vec![p(r"C:\r\c")]), ctl: OpCtl::default() });
    let active = provider.paths.active.load(Ordering::Acquire);
    assert!(provider.paths.pending.lock().unwrap().is_empty());
    let limit = Duration::from_millis(100);
    let start = Instant::now();
    provider.wait_idle(limit);
    let elapsed = start.elapsed();
    RELEASE.0.send(()).unwrap();
    assert!(elapsed >= limit, "idle after {elapsed:?} while reading the clipboard");
    assert_eq!(active, 2);
    provider.wait_idle(Duration::from_secs(5));
    assert!(matches!(rx.try_recv(), Ok(ProviderEvent::OpDone { id: 1, error: Some(_), .. })));
    assert!(matches!(rx.try_recv(), Ok(ProviderEvent::OpDone { id: 2, error: None, .. })));
    assert_eq!(provider.paths.active.load(Ordering::Acquire), 0);
}

#[test]
fn queued_turns_release_only_their_own_dependents() {
    let queue = Arc::new(PathQueue::default());
    let job = Job::detached(flit_core::provider::Resolve::Skip);
    let reserve = |path: &str| queue.accept().reserve(&FileOp::Delete(vec![FsPath::parse(path).unwrap()]), &job);
    let mut children = (0..100).map(|i| reserve(&format!("/src/{i}")).0).collect::<Vec<_>>();
    let (parent, blocked) = reserve("/src");
    assert!(blocked);
    let (later, blocked) = reserve("/src/1");
    assert!(blocked);
    let (independent, blocked) = reserve("/src2");
    assert!(!blocked);
    assert!(independent.wait(&job));
    children.truncate(1);
    assert!(parent.blocked());
    drop(children);
    assert!(parent.wait(&job));
    assert!(later.blocked());
    drop(parent);
    assert!(later.wait(&job));
}

#[test]
fn operations_queue_behind_a_change_to_what_they_read_or_write() {
    let paths = |items: &[&str]| items.iter().map(|p| FsPath::parse(p).unwrap()).collect::<Vec<_>>();
    let copy = |from: &str, to: &str| FileOp::Copy { items: paths(&[from]), dest: FsPath::parse(to).unwrap() };
    let move_ = |from: &str, to: &str| FileOp::Move { items: paths(&[from]), dest: FsPath::parse(to).unwrap() };
    let rename = |item: &str, name: &str| FileOp::Rename { item: FsPath::parse(item).unwrap(), name: name.as_bytes().to_vec() };
    let delete = |item: &str| FileOp::Delete(paths(&[item]));
    let cases = [
        (copy("/src/a", "/out"), copy("/src/a", "/far"), false),
        (copy("/src/a", "/out"), copy("/src/b", "/out"), true),
        (copy("/src/a", "/out"), copy("/out/a", "/far"), true),
        (copy("/src/a", "/out"), move_("/src/a", "/far"), true),
        (copy("/src/a", "/out"), rename("/src/a", "b"), true),
        (copy("/src/a", "/out"), delete("/src/a"), true),
        (copy("/src/a", "/out"), delete("/src/a/part"), true),
        (copy("/src/a", "/out"), delete("/src/b"), false),
        (move_("/src/a", "/out"), delete("/src/b"), false),
        (move_("/src/a", "/out"), delete("/out/x"), true),
        (rename("/src/a", "b"), delete("/src/b"), true),
        (rename("/src/a", "b"), copy("/new/x", "/src/b"), true),
        (rename("/src/a", "b"), copy("/src/b", "/far"), true),
        (rename("/src/a", "b"), rename("/src/c", "b"), true),
        (rename("/src/a", "b"), rename("/src/c", "d"), false),
    ];
    let plain = |op: &FileOp| (op.clone(), Job::detached(flit_core::provider::Resolve::Skip));
    let replayed = |op: &FileOp| {
        let replay = flit_core::undo::Replay { steps: vec![op.clone()], checks: Vec::new(), recheck_tree: false, captured_ns: None };
        (FileOp::Delete(Vec::new()), Job::new(OpCtl::checked(replay), Box::new(|_| {}), Box::new(|_| {})))
    };
    for (a, b, want) in &cases {
        for (first, second) in [(plain(a), plain(b)), (plain(b), plain(a)), (replayed(a), plain(b)), (plain(b), replayed(a))] {
            let queue = Arc::new(PathQueue::default());
            let (_first, _) = queue.accept().reserve(&first.0, &first.1);
            let (_second, blocked) = queue.accept().reserve(&second.0, &second.1);
            assert_eq!(blocked, *want, "{a:?} and {b:?}, queued as {:?} then {:?}", first.0, second.0);
        }
    }
}

#[test]
fn reserved_paths_follow_filesystem_case_roots_and_component_boundaries() {
    let queue = Arc::new(PathQueue::default());
    let job = Job::detached(flit_core::provider::Resolve::Skip);
    let paths = ["/", "/F", "/f", "/f2", "/f/sub", "/f\\sub", r"C:\", r"C:\A", r"c:\a\B", r"C:\ab", r"D:\A", r"\\host\share\", r"\\HOST\Share\x"].map(|p| FsPath::parse(p).unwrap());
    for a in &paths {
        let (_first, _) = queue.accept().reserve(&FileOp::Delete(vec![a.clone()]), &job);
        for b in &paths {
            let (_second, blocked) = queue.accept().reserve(&FileOp::Delete(vec![b.clone()]), &job);
            assert_eq!(blocked, b.same(a) || a.is_inside(b) || b.is_inside(a), "{a:?} {b:?}");
        }
    }
}

#[test]
fn a_paused_transfer_waiting_for_a_volume_holds_up_nobody_else() {
    let gate = Arc::new(Gate::default());
    let job = || Job::detached(flit_core::provider::Resolve::Skip);
    let first = gate.enter(b"d".to_vec(), &job()).unwrap();
    let ctl = OpCtl::default();
    ctl.pause(true);
    let (queued, stages) = unbounded();
    let (entered, turns) = unbounded();
    let waiting = {
        let (gate, ctl) = (gate.clone(), ctl.clone());
        std::thread::spawn(move || {
            let job = Job::new(ctl, Box::new(move |p| queued.send(p.stage).unwrap()), Box::new(|_| {}));
            entered.send(gate.enter(b"d".to_vec(), &job).is_some()).unwrap();
        })
    };
    std::thread::sleep(Duration::from_millis(150));
    let (freed, done) = unbounded();
    let others = {
        let gate = gate.clone();
        std::thread::scope(|s| {
            let released = freed.clone();
            s.spawn(move || {
                drop(first);
                released.send("released").unwrap();
            });
            s.spawn(move || {
                let turn = gate.enter(b"e".to_vec(), &job());
                freed.send(if turn.is_some() { "entered" } else { "refused" }).unwrap();
            });
            let limit = Instant::now() + Duration::from_secs(1);
            let mut seen = Vec::from_iter(std::iter::from_fn(|| done.recv_deadline(limit).ok()).take(2));
            ctl.pause(false);
            seen.sort_unstable();
            seen
        })
    };
    assert_eq!(others, ["entered", "released"]);
    assert_eq!(stages.recv_timeout(Duration::from_secs(5)), Ok(Stage::Queued));
    assert_eq!(turns.recv_timeout(Duration::from_secs(5)), Ok(true));
    waiting.join().unwrap();
}

#[test]
fn a_mount_waiting_for_the_user_does_not_hold_up_opening_files() {
    use std::sync::LazyLock;
    static ANSWER: LazyLock<(Sender<()>, crossbeam_channel::Receiver<()>)> = LazyLock::new(unbounded);

    struct AskingShell;
    impl Shell for AskingShell {
        fn new() -> Result<Self, PlatformError> {
            Ok(Self)
        }
        fn icon(&mut self, _: &IconRequest) -> Option<Bitmap> {
            None
        }
        fn type_name(&mut self, _: &[u8]) -> Option<String> {
            None
        }
        fn open(&mut self, path: &FsPath) -> Result<(), PlatformError> {
            Err(PlatformError::new(1, format!("opened {}", path.display())))
        }
        fn mount(&mut self, device: &FsPath) -> Result<FsPath, PlatformError> {
            ANSWER.1.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(device.join(b"mounted"))
        }
        fn launch(&mut self, launch: &Launch) -> Result<(), PlatformError> {
            Err(PlatformError::new(1, format!("{launch:?}")))
        }
    }
    impl FileOps for AskingShell {
        fn file_op(&mut self, _: &FileOp, _: &Job) -> OpOutcome {
            OpOutcome::default()
        }
        fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
            Err(PlatformError::new(-1, "empty"))
        }
        fn clear_clipboard(&mut self, _cut: u64) {}
    }
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, NoWatch, AskingShell>(fs(), 1, tx, Arc::new(|| {})).unwrap();
    let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let failed = |event: ProviderEvent, tab, text: &str| assert!(matches!(&event, ProviderEvent::OpDone { tab: t, id: 0, error: Some(e), .. } if *t == tab && e.message.starts_with(text)), "{event:?}");
    let launch = |tab, launch| provider.submit(ProviderRequest::Launch { tab, launch });
    launch(1, Launch::Mount(p("/dev/sdb1")));
    launch(1, Launch::Mount(p("/dev/sdc1")));
    launch(1, Launch::Eject(p("/dev/sdc1")));
    provider.submit(ProviderRequest::Open { tab: 2, path: p(r"C:\r\a.txt") });
    launch(2, Launch::Display(p(r"C:\r\a.txt")));
    failed(next(), 2, r"opened C:\r\a.txt");
    failed(next(), 2, "Display");
    assert!(rx.try_recv().is_err());
    ANSWER.0.send(()).unwrap();
    assert_eq!(next(), ProviderEvent::Navigate { tab: 1, path: p("/dev/sdb1/mounted") });
    ANSWER.0.send(()).unwrap();
    assert_eq!(next(), ProviderEvent::Navigate { tab: 1, path: p("/dev/sdc1/mounted") });
    failed(next(), 1, "Eject");
}

#[test]
fn a_blocked_watch_delays_only_the_watching_of_other_folders() {
    use std::sync::LazyLock;
    type Signal = (Sender<String>, crossbeam_channel::Receiver<String>);
    static ASKED: LazyLock<Signal> = LazyLock::new(unbounded);
    static RELEASE: LazyLock<Signal> = LazyLock::new(unbounded);

    struct StuckWatch;
    impl Watcher for StuckWatch {
        fn new(_: Sender<ProviderEvent>, _: Wake) -> Result<Self, PlatformError> {
            Ok(Self)
        }
        fn watch(&mut self, tab: TabId, gen: u64, dir: Option<&FsPath>) {
            ASKED.0.send(format!("{tab} {gen} {}", dir.map_or("-".into(), |d| d.display()))).unwrap();
            let slow = dir.is_some_and(|d| d.file_name() == b"slow");
            if slow || dir.is_some_and(|d| d.kind() == PathKind::RecycleBin) {
                RELEASE.1.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            if slow {
                std::thread::sleep(ARM_LIMIT);
            }
        }
    }
    let (tx, rx) = unbounded();
    let provider = LocalProvider::new::<_, StuckWatch, NoShell>(HangFs(Mutex::new(None)), 1, tx, Arc::new(|| {})).unwrap();
    let show = |tab, path: &str| {
        let (slot, cancel) = (Arc::new(SnapshotSlot::default()), GenToken::default());
        cancel.set(1);
        provider.submit(ProviderRequest::Watch { tab, gen: 1, path: Some(p(path)) });
        provider.submit(request(tab, path, &slot, &cancel));
        slot
    };
    provider.watch_bin();
    assert!(ASKED.1.recv_timeout(Duration::from_secs(5)).unwrap().starts_with(&LocalProvider::BIN_WATCH.to_string()));
    let start = Instant::now();
    assert_eq!(wait_for(&show(2, r"C:\here")).listing.len(), 1);
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    assert!(rx.try_recv().is_err());
    RELEASE.0.send(String::new()).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(ProviderEvent::Rescan { tab: 2, gen: 1 }));
    assert_eq!(ASKED.1.recv_timeout(Duration::from_secs(5)).unwrap(), r"2 1 C:\here");
    let show_slow = |path: &str| {
        assert_eq!(wait_for(&show(3, path)).listing.len(), 1);
        RELEASE.0.send(String::new()).unwrap();
        assert_eq!(ASKED.1.recv_timeout(Duration::from_secs(5)).unwrap(), format!("3 1 {path}"));
    };
    show_slow(r"C:\slow");
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(ProviderEvent::Rescan { tab: 3, gen: 1 }), "changes made before the slow watch was set must appear");
    show_slow(r"C:\slow");
    assert_eq!(wait_for(&show(4, r"C:\next")).listing.len(), 1);
    assert_eq!(ASKED.1.recv_timeout(Duration::from_secs(5)).unwrap(), r"4 1 C:\next");
    assert!(!rx.try_iter().any(|e| matches!(e, ProviderEvent::Rescan { tab: 3, .. })), "a folder that is slow by itself must not reload forever");
    show_slow(r"C:\other\slow");
    assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(ProviderEvent::Rescan { tab: 3, gen: 1 }), "another slow folder in the same tab is read again too");
}

#[test]
fn a_network_folder_is_watched_unless_its_share_fails() {
    struct Answer(Option<FsErrorKind>);
    impl Fs for Answer {
        fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            self.0.map_or(Ok(()), |kind| Err(FsError { kind, code: 1 }))
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
    }
    let answers = [(None, true), (Some(FsErrorKind::NotFound), true), (Some(FsErrorKind::AccessDenied), true), (Some(FsErrorKind::NotADirectory), true), (Some(FsErrorKind::Unavailable), false), (Some(FsErrorKind::Other), false)];
    let (watch, commands) = unbounded();
    for (error, watched) in answers {
        let mut job = remote_test_job();
        let dir = job.path.clone();
        job.watch = Some(dir.clone());
        list_remote(Arc::new(Answer(error)), job, watch.clone(), Arc::new(|| {}), REMOTE_TIMEOUT).unwrap();
        match commands.recv_timeout(Duration::from_secs(5)).unwrap() {
            WatchCmd::Arm { tab: 1, gen: 1, path, .. } => assert_eq!(path, watched.then_some(dir), "{error:?}"),
            _ => panic!("unexpected watch command"),
        }
    }
}

#[test]
fn a_late_network_failure_leaves_the_watch_of_the_next_folder() {
    use std::sync::LazyLock;
    type Asked = (u64, bool);
    static ASKED: LazyLock<(Sender<Asked>, crossbeam_channel::Receiver<Asked>)> = LazyLock::new(unbounded);

    struct LogWatch;
    impl Watcher for LogWatch {
        fn new(_: Sender<ProviderEvent>, _: Wake) -> Result<Self, PlatformError> {
            Ok(Self)
        }
        fn watch(&mut self, _: TabId, gen: u64, dir: Option<&FsPath>) {
            ASKED.0.send((gen, dir.is_some())).unwrap();
        }
    }
    struct Dead;
    impl Fs for Dead {
        fn read_dir(&self, _: &FsPath, _: &mut ListingBuilder<'_>) -> Result<(), FsError> {
            Err(FsError { kind: FsErrorKind::Unavailable, code: 64 })
        }
        fn seek_penalty(&self, _: &FsPath) -> Option<bool> {
            None
        }
    }
    let (held, late) = unbounded();
    let mut job = remote_test_job();
    let cancel = job.cancel.clone();
    job.watch = Some(job.path.clone());
    list_remote(Arc::new(Dead), job, held, Arc::new(|| {}), REMOTE_TIMEOUT).unwrap();
    let failure = late.recv_timeout(Duration::from_secs(5)).unwrap();
    cancel.set(2);
    let watch = start_watcher::<LogWatch>(unbounded().0, Arc::new(|| {})).unwrap();
    let show = |gen| WatchCmd::Arm { tab: 1, gen, path: Some(p(r"C:\next")), cancel: cancel.clone(), armed: None };
    watch.send(show(2)).unwrap();
    watch.send(failure).unwrap();
    watch.send(WatchCmd::Stop { tab: 1, gen: 3 }).unwrap();
    let asked: Vec<_> = (0..2).map(|_| ASKED.1.recv_timeout(Duration::from_secs(5)).unwrap()).collect();
    assert_eq!(asked, [(2, true), (3, false)]);
}
