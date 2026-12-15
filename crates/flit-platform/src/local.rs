use crate::{FileOps, Fs, Job, MountPrompt, PlatformError, Provider, Shell, Wake, Watcher};
use crate::scheduler::{LaneKey, Priority, Progress, Scheduler};
use crossbeam_channel::{bounded, unbounded, Sender};
use flit_core::archive::ArchiveOp;
use flit_core::digest::HashKind;
use flit_core::desktop_ini::{self, FolderKind};
use flit_core::listing::{attr, DirSnapshot, DirStats, Listing, ListingBuilder};
use flit_core::path::PathKind;
use flit_core::provider::{FileOp, GenToken, Launch, OpCtl, OpError, OpId, OpReport, SnapshotSlot, Stage, Totals};
use flit_core::sort::{self, CaseMode, SortKeys, ViewSpec};
use flit_core::tags::{TagCell, Tags};
use flit_core::{FsError, FsErrorKind, FsPath, Location, ProviderEvent, ProviderRequest, TabId};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(crate) const PARTIAL_EVERY: Duration = Duration::from_millis(16);
pub(crate) const PARTIAL_COST_FACTOR: u32 = 4;
const QUEUE_POLL: Duration = Duration::from_millis(50);

type PickerMime = fn(&FsPath) -> Option<Arc<[String]>>;

struct ListJob {
    tab: TabId,
    gen: u64,
    path: FsPath,
    view: ViewSpec,
    case: CaseMode,
    out: Arc<SnapshotSlot>,
    cancel: GenToken,
    watch: Option<FsPath>,
    tags: Arc<Tags>,
    picker_mime: Option<PickerMime>,
}

struct SizesJob {
    tab: TabId,
    gen: u64,
    dir: FsPath,
    items: Vec<(u32, Vec<u8>)>,
    cancel: GenToken,
    allowed: [bool; 3],
}

enum ShellJob {
    Open(FsPath),
    Launch(Launch),
    Access(OpId, Vec<FsPath>),
}

struct HashMsg {
    tab: TabId,
    id: OpId,
    file: FsPath,
    kinds: Vec<HashKind>,
    ctl: OpCtl,
}

struct OpMsg {
    tab: TabId,
    id: OpId,
    op: FileOp,
    ctl: OpCtl,
}

#[derive(Clone)]
struct Reply {
    tab: TabId,
    id: OpId,
    events: Sender<ProviderEvent>,
    wake: Wake,
}

impl Reply {
    fn send(&self, ev: ProviderEvent) {
        let _ = self.events.send(ev);
        (self.wake)();
    }

    fn done(&self, (error, report): (Option<OpError>, Option<OpReport>)) {
        self.send(ProviderEvent::OpDone { tab: self.tab, id: self.id, error, report });
    }

    fn finish(&self, (error, report, untrashable): Finished) {
        if !untrashable.is_empty() {
            self.send(ProviderEvent::Untrashable { tab: self.tab, id: self.id, items: untrashable });
        }
        self.done((error, report));
    }

    fn job(&self, ctl: OpCtl) -> Job {
        let (p, c, f, b) = (self.clone(), self.clone(), self.clone(), self.clone());
        let review = ctl.clone();
        Job::asking_with_conflicts(
            ctl,
            Box::new(move |progress| p.send(ProviderEvent::OpProgress { tab: p.tab, id: p.id, progress })),
            Box::new(move |conflict| c.send(ProviderEvent::OpConflict { tab: c.tab, id: c.id, conflict })),
            Box::new(move |failure| f.send(ProviderEvent::OpFailure { tab: f.tab, id: f.id, failure })),
            Box::new(move |conflicts| {
                if b.events.send(ProviderEvent::OpConflicts { tab: b.tab, id: b.id, conflicts }).is_ok() {
                    (b.wake)();
                } else {
                    review.cancel();
                }
            }),
        )
    }
}

#[derive(Default)]
struct Gate {
    busy: Mutex<HashSet<Vec<u8>>>,
    freed: Condvar,
}

struct Turn<'a> {
    gate: &'a Gate,
    key: Vec<u8>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.gate.busy.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key);
        self.gate.freed.notify_all();
    }
}

impl Gate {
    fn enter(&self, key: Vec<u8>, job: &Job) -> Option<Turn<'_>> {
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        while busy.contains(&key) {
            if job.cancelled() {
                return None;
            }
            if job.progress().stage != Stage::Queued {
                job.update(|p| p.stage = Stage::Queued);
            }
            busy = self.freed.wait_timeout(busy, QUEUE_POLL).unwrap_or_else(|e| e.into_inner()).0;
        }
        busy.insert(key.clone());
        Some(Turn { gate: self, key })
    }
}

fn transfer_volume(fs: &dyn Fs, op: &FileOp) -> Option<Vec<u8>> {
    let volume = |p: &FsPath| fs.volume_key(p);
    let crosses = |a: &FsPath, b: &FsPath| volume(a) != volume(b);
    match op {
        FileOp::Copy { dest, .. } | FileOp::Segments { dest, .. } => Some(volume(dest)),
        FileOp::Dedup { keep, .. } | FileOp::RestoreDedup { keep, .. } => Some(volume(keep)),
        FileOp::Move { items, dest } if items.iter().any(|i| crosses(i, dest)) => Some(volume(dest)),
        FileOp::MoveTo(pairs) if pairs.iter().any(|(a, b)| crosses(a, b)) => pairs.first().map(|(_, b)| volume(b)),
        FileOp::Archive(ArchiveOp::Compress { archive, .. }) => Some(volume(archive)),
        FileOp::Archive(ArchiveOp::Extract { archives, dest, .. }) => dest.as_ref().or(archives.first()).map(volume),
        _ => None,
    }
}

fn quick(op: &FileOp) -> bool {
    matches!(op, FileOp::Rename { .. } | FileOp::NewFolder { .. } | FileOp::NewFile { .. } | FileOp::NewStream { .. } | FileOp::Link { .. } | FileOp::Restore(_) | FileOp::FolderIcon { .. })
}

#[derive(Default)]
struct OperationPaths {
    reads: Vec<FsPath>,
    writes: Vec<FsPath>,
}

impl OperationPaths {
    fn add(&mut self, op: &FileOp) {
        if let FileOp::Copy { items, dest } = op {
            self.reads.extend_from_slice(items);
            self.writes.push(dest.clone());
            return;
        }
        let paths = std::cell::RefCell::new(&mut self.writes);
        op.all_paths(|path| {
            paths.borrow_mut().push(path.clone());
            true
        });
        let FileOp::Rename { item, name } = op else { return };
        if let Some(parent) = item.parent() {
            self.writes.push(parent.join(name));
        }
    }

    fn conflicts(&self, other: &Self) -> bool {
        let overlap = |a: &FsPath, b: &FsPath| a.same(b) || a.is_inside(b) || b.is_inside(a);
        self.writes.iter().any(|a| other.writes.iter().chain(&other.reads).any(|b| overlap(a, b))) || self.reads.iter().any(|a| other.writes.iter().any(|b| overlap(a, b)))
    }
}

#[derive(Default)]
struct PathQueue {
    pending: Mutex<Vec<Arc<OperationPaths>>>,
    freed: Condvar,
}

struct PathTurn {
    queue: Arc<PathQueue>,
    paths: Arc<OperationPaths>,
}

impl PathQueue {
    fn reserve(self: &Arc<Self>, op: &FileOp, job: &Job) -> (PathTurn, bool) {
        let mut paths = OperationPaths::default();
        if let Some(replay) = job.ctl().replay() {
            for step in &replay.steps {
                paths.add(step);
            }
            paths.reads.extend(replay.checks.iter().map(|(path, _)| path.clone()));
        } else {
            paths.add(op);
        }
        let paths = Arc::new(paths);
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let blocked = pending.iter().any(|earlier| paths.conflicts(earlier));
        pending.push(paths.clone());
        (PathTurn { queue: self.clone(), paths }, blocked)
    }
}

impl PathTurn {
    fn wait(&self, job: &Job) -> bool {
        let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if job.cancelled() {
                return false;
            }
            if !pending.iter().take_while(|earlier| !Arc::ptr_eq(earlier, &self.paths)).any(|earlier| self.paths.conflicts(earlier)) {
                return true;
            }
            if job.progress().stage != Stage::Queued {
                drop(pending);
                job.update(|p| p.stage = Stage::Queued);
                pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            } else {
                pending = self.queue.freed.wait_timeout(pending, QUEUE_POLL).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
    }
}

impl Drop for PathTurn {
    fn drop(&mut self) {
        self.queue.pending.lock().unwrap_or_else(|e| e.into_inner()).retain(|paths| !Arc::ptr_eq(paths, &self.paths));
        self.queue.freed.notify_all();
    }
}

enum WatchCmd {
    Bin,
    BinChanged,
    Arm { tab: TabId, gen: u64, path: FsPath, cancel: GenToken, armed: Sender<()> },
    Stop { tab: TabId, gen: u64 },
}

pub struct LocalProvider {
    jobs: Sender<ListJob>,
    sizes: Sender<SizesJob>,
    ops: Sender<OpMsg>,
    shell: Sender<(TabId, ShellJob)>,
    hashes: Sender<HashMsg>,
    watch: Sender<WatchCmd>,
    pending_watch: Mutex<HashMap<TabId, (u64, FsPath)>>,
    busy: Arc<AtomicUsize>,
    tags: TagCell,
    measure_fs: Arc<dyn Fs>,
    measure_events: Sender<ProviderEvent>,
    measure_wake: Wake,
    picker_mime: Option<PickerMime>,
}

fn spawn(name: String, body: impl FnOnce() + Send + 'static) -> Result<(), PlatformError> {
    #[cfg(test)]
    if tests::REFUSE_THREAD.get() == name {
        return Err(PlatformError::new(-1, "thread creation refused"));
    }
    std::thread::Builder::new().name(name.clone()).spawn(body).map(drop).map_err(|e| PlatformError::new(-1, format!("cannot start {name}: {e}")))
}

impl LocalProvider {
    pub const BIN_WATCH: TabId = TabId::MAX;

    pub fn watch_bin(&self) {
        let _ = self.watch.send(WatchCmd::Bin);
    }

    pub fn bin_changed(&self) {
        let _ = self.watch.send(WatchCmd::BinChanged);
    }

    pub fn new<F: Fs, W: Watcher, S: Shell + FileOps + 'static>(fs: F, threads: usize, events: Sender<ProviderEvent>, wake: Wake) -> Result<Self, PlatformError> {
        let fs = Arc::new(fs);
        let mut watcher = W::new(events.clone(), wake.clone())?;
        let (watch, watch_rx) = unbounded::<WatchCmd>();
        let (bin_events, bin_wake) = (events.clone(), wake.clone());
        spawn("flit-watch-ctl".into(), move || {
            let mut deadline = None;
            let mut generation = 0;
            loop {
                let cmd = if let Some(at) = deadline {
                    if Instant::now() >= at {
                        deadline = None;
                        generation += 1;
                        watcher.watch(Self::BIN_WATCH, generation, Some(&FsPath::recycle_bin()));
                        let _ = bin_events.send(ProviderEvent::Rescan { tab: Self::BIN_WATCH, gen: 0 });
                        bin_wake();
                        continue;
                    }
                    match watch_rx.recv_deadline(at) {
                        Ok(cmd) => cmd,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                        Err(_) => break,
                    }
                } else if let Ok(cmd) = watch_rx.recv() {
                    cmd
                } else {
                    break;
                };
                match cmd {
                    WatchCmd::Bin => {
                        generation += 1;
                        watcher.watch(Self::BIN_WATCH, generation, Some(&FsPath::recycle_bin()));
                    }
                    WatchCmd::BinChanged => {
                        deadline.get_or_insert_with(|| Instant::now() + Duration::from_millis(180));
                    }
                    WatchCmd::Arm { tab, gen, path, cancel, armed } => {
                        if cancel.is_current(gen) {
                            watcher.watch(tab, gen, Some(&path));
                        }
                        let _ = armed.send(());
                    }
                    WatchCmd::Stop { tab, gen } => watcher.watch(tab, gen, None),
                }
            }
        })?;
        let (jobs, rx) = unbounded::<ListJob>();
        for k in 0..threads.max(1) {
            let (rx, fs, wake, watch) = (rx.clone(), fs.clone(), wake.clone(), watch.clone());
            spawn(format!("flit-fs-{k}"), move || {
                for job in rx {
                    if !job.cancel.is_current(job.gen) {
                        continue;
                    }
                    if fs.remote(&job.path) {
                        let _ = list_remote(fs.clone(), job, watch.clone(), wake.clone(), REMOTE_TIMEOUT);
                    } else {
                        run_list(&*fs, job, &watch, &wake);
                    }
                }
            })?;
        }
        let (sizes, sizes_rx) = unbounded::<SizesJob>();
        let (sizes_fs, sizes_events, sizes_wake) = (fs.clone(), events.clone(), wake.clone());
        let scheduler = Scheduler::new(3).map_err(|e| PlatformError::new(-1, format!("cannot start the background scheduler: {e}")))?;
        spawn("flit-sizes".into(), move || {
            for job in sizes_rx {
                if !job.cancel.is_current(job.gen) {
                    continue;
                }
                let (key, limit) = if let Some(server) = sizes_fs.server_key(&job.dir) {
                    (LaneKey::Server(server), 2)
                } else {
                    let limit = if sizes_fs.seek_penalty(&job.dir) == Some(false) { 2 } else { 1 };
                    (LaneKey::Volume(sizes_fs.volume_key(&job.dir)), limit)
                };
                let (fs, events, wake) = (sizes_fs.clone(), sizes_events.clone(), sizes_wake.clone());
                scheduler.schedule(Priority::Visible, key, limit, "folder sizes", move |progress| run_sizes(&*fs, job, &events, &wake, &progress));
            }
        })?;
        let (shell, shell_rx) = unbounded::<(TabId, ShellJob)>();
        let (open_events, open_wake) = (events.clone(), wake.clone());
        spawn("flit-shell-open".into(), move || {
            let mut sh = S::new();
            for (tab, job) in shell_rx {
                let connect = match &job {
                    ShellJob::Launch(Launch::ConnectServer(uri) | Launch::ConnectAndSaveServer(uri)) => Some((uri.clone(), None)),
                    ShellJob::Launch(Launch::ConnectNetwork { uri, gen }) => Some((uri.clone(), Some(*gen))),
                    _ => None,
                };
                if let Some((uri, gen)) = connect {
                    let save = matches!(job, ShellJob::Launch(Launch::ConnectAndSaveServer(_)));
                    let (events, wake) = (open_events.clone(), open_wake.clone());
                    let started = spawn("flit-connect".into(), move || {
                        let prompt = MountPrompt::new(tab, events.clone(), wake.clone()).at_generation(gen);
                        let done = S::new().and_then(|mut sh| sh.connect_asking(&uri, &prompt));
                        if let Err(error) = &done {
                            let address = flit_core::redact::passwords(&uri);
                            let message = error.to_string();
                            let message = flit_core::redact::passwords(&message);
                            tracing::error!(%address, %message, "cannot connect to server");
                        }
                        let event = match gen {
                            Some(gen) => Some(ProviderEvent::NetworkConnected { tab, gen, result: done.map_err(|e| e.to_string()) }),
                            None => shell_event(tab, done.map(|p| p.map(|path| if save { ProviderEvent::SavedServerConnected { tab, address: uri, path } } else { ProviderEvent::Navigate { tab, path } }))),
                        };
                        if let Some(event) = event {
                            let _ = events.send(event);
                            wake();
                        }
                    });
                    if let Err(e) = started {
                        let event = match gen {
                            Some(gen) => ProviderEvent::NetworkConnected { tab, gen, result: Err(e.to_string()) },
                            None => ProviderEvent::OpDone { tab, id: 0, error: Some(e.operation_error()), report: None },
                        };
                        let _ = open_events.send(event);
                        open_wake();
                    }
                    continue;
                }
                let Some(event) = shell_event(tab, sh.as_mut().map_err(|e| e.clone()).and_then(|sh| run_shell(sh, tab, job))) else { continue };
                let _ = open_events.send(event);
                open_wake();
            }
        })?;
        let (hashes, hash_rx) = unbounded::<HashMsg>();
        let (hash_fs, hash_events, hash_wake) = (fs.clone(), events.clone(), wake.clone());
        spawn("flit-hash".into(), move || {
            for HashMsg { tab, id, file, kinds, ctl } in hash_rx {
                let (fs, reply) = (hash_fs.clone(), Reply { tab, id, events: hash_events.clone(), wake: hash_wake.clone() });
                let failed = reply.clone();
                let started = spawn(format!("flit-hash-{id}"), move || {
                    let job = reply.job(ctl);
                    let result = fs.hash(&file, &kinds, &job).map_err(|e| if job.cancelled() { CANCELLED.to_owned() } else { e.message });
                    reply.send(ProviderEvent::Hashed { tab, id, result });
                });
                if let Err(e) = started {
                    failed.send(ProviderEvent::Hashed { tab, id, result: Err(e.message) });
                }
            }
        })?;
        let measure_fs: Arc<dyn Fs> = fs.clone();
        let (measure_events, measure_wake) = (events.clone(), wake.clone());
        let (ops, ops_rx) = unbounded::<OpMsg>();
        let busy = Arc::new(AtomicUsize::new(0));
        let (gate, running, ops_fs) = (Arc::new(Gate::default()), busy.clone(), fs.clone());
        let paths = Arc::new(PathQueue::default());
        let (quick_ops, quick_rx) = unbounded::<(FileOp, bool, Job, Reply, PathTurn)>();
        let quick_running = busy.clone();
        spawn("flit-quick-ops".into(), move || {
            let mut sh = S::new();
            for (op, cut, job, reply, turn) in quick_rx {
                match &mut sh {
                    Ok(_) if job.cancelled() => reply.done((Some(OpError::new(crate::PlatformErrorKind::Cancelled, CANCELLED)), Some(OpReport::new(op, Vec::new())))),
                    Ok(sh) => reply.finish(perform(sh, op, cut, &job)),
                    Err(e) => reply.done((Some(e.operation_error()), None)),
                }
                drop(turn);
                quick_running.fetch_sub(1, Ordering::AcqRel);
            }
        })?;
        spawn("flit-shell-ops".into(), move || {
            let mut sh = S::new();
            for OpMsg { tab, id, op, ctl } in ops_rx {
                let reply = Reply { tab, id, events: events.clone(), wake: wake.clone() };
                let sh = match &mut sh {
                    Ok(sh) => sh,
                    Err(e) => {
                        reply.done((Some(e.operation_error()), None));
                        continue;
                    }
                };
                let (op, cut) = match resolve_paste(sh, op) {
                    Ok(resolved) => resolved,
                    Err(e) => {
                        reply.done((Some(e), None));
                        continue;
                    }
                };
                let job = reply.job(ctl);
                running.fetch_add(1, Ordering::AcqRel);
                let (path_turn, blocked) = paths.reserve(&op, &job);
                if !blocked && job.ctl().replay().is_none() && !job.ctl().includes_companions() && quick(&op) {
                    if quick_ops.send((op, cut, job, reply.clone(), path_turn)).is_err() {
                        running.fetch_sub(1, Ordering::AcqRel);
                        reply.done((Some(flit_core::i18n::S::ErrorsOpsUndoUnavailable.en().into()), None));
                    }
                    continue;
                }
                let (gate, running, failed, fs) = (gate.clone(), running.clone(), reply.clone(), ops_fs.clone());
                let worker_running = running.clone();
                let started = spawn(format!("flit-op-{id}"), move || {
                    let cancelled = |op| (Some(OpError::new(crate::PlatformErrorKind::Cancelled, CANCELLED)), Some(OpReport::new(op, Vec::new())), Vec::new());
                    let result = if path_turn.wait(&job) {
                        let turn = transfer_volume(&*fs, &op).map(|key| gate.enter(key, &job));
                        match (turn.as_ref().is_some_and(Option::is_none), S::new()) {
                            (true, _) => cancelled(op),
                            (false, Ok(mut sh)) => {
                                let reviewed = !matches!(op, FileOp::Rename { .. });
                                let planned = if job.ctl().includes_companions() { job.prepare_companions(&*fs, op) } else { Ok(op) };
                                match planned {
                                    Ok(op) if !reviewed || S::reviews_transfer_conflicts() || job.preflight_conflicts(|| crate::conflicts::collect(&*fs, &op, job.ctl())) => perform(&mut sh, op, cut, &job),
                                    Ok(op) => cancelled(op),
                                    Err(_) if job.cancelled() => (Some(OpError::new(crate::PlatformErrorKind::Cancelled, CANCELLED)), None, Vec::new()),
                                    Err(e) => (Some(e.into()), None, Vec::new()),
                                }
                            }
                            (false, Err(e)) => (Some(e.operation_error()), None, Vec::new()),
                        }
                    } else {
                        cancelled(op)
                    };
                    reply.finish(result);
                    if let Some(notice) = job.take_notice() {
                        reply.send(ProviderEvent::OpNotice { tab: reply.tab, text: notice.en().into() });
                    }
                    drop(path_turn);
                    worker_running.fetch_sub(1, Ordering::AcqRel);
                });
                if let Err(e) = started {
                    running.fetch_sub(1, Ordering::AcqRel);
                    failed.done((Some(e.operation_error()), None));
                }
            }
        })?;
        Ok(Self { jobs, sizes, ops, shell, hashes, watch, pending_watch: Mutex::default(), busy, tags: TagCell::default(), measure_fs, measure_events, measure_wake, picker_mime: None })
    }

    pub fn with_picker_mime(mut self, picker_mime: PickerMime) -> Self {
        self.picker_mime = Some(picker_mime);
        self
    }

    pub fn tags(&self) -> &TagCell {
        &self.tags
    }

    pub fn wait_idle(&self, limit: Duration) {
        let end = Instant::now() + limit;
        while self.busy.load(Ordering::Acquire) > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub const CANCELLED: &str = "The operation was cancelled";

fn is_shortcut(p: &FsPath) -> bool {
    let b = p.as_bytes();
    b.len() > 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".lnk")
}

fn is_launcher(p: &FsPath) -> bool {
    let b = p.as_bytes();
    p.kind() == PathKind::Unix && b.len() > 8 && b[b.len() - 8..].eq_ignore_ascii_case(b".desktop")
}

#[cfg(windows)]
fn from_std(p: &std::path::Path) -> Option<FsPath> {
    let s = p.to_string_lossy();
    let plain = match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned(),
    };
    FsPath::parse(&plain)
}

#[cfg(unix)]
fn from_std(p: &std::path::Path) -> Option<FsPath> {
    use std::os::unix::ffi::OsStrExt;
    FsPath::parse_bytes(p.as_os_str().as_bytes())
}

pub fn real_path<S: Shell>(sh: &mut S, item: &FsPath) -> Option<FsPath> {
    if let Some(target) = is_shortcut(item).then(|| sh.link_target(item)).flatten() {
        return Some(target);
    }
    from_std(&std::fs::canonicalize(crate::std_path(item)).ok()?)
}

fn shell_event(tab: TabId, done: Result<Option<ProviderEvent>, PlatformError>) -> Option<ProviderEvent> {
    match done {
        Ok(event) => event,
        Err(e) => Some(ProviderEvent::OpDone { tab, id: 0, error: Some(e.operation_error()), report: None }),
    }
}

fn run_shell<S: Shell>(sh: &mut S, tab: TabId, job: ShellJob) -> Result<Option<ProviderEvent>, PlatformError> {
    let go = |path: FsPath| Some(ProviderEvent::Navigate { tab, path });
    let job = match job {
        ShellJob::Open(p) if is_launcher(&p) => match sh.shortcut_folder(&p) {
            Some(dir) => return Ok(go(dir)),
            None => ShellJob::Open(p),
        },
        job => job,
    };
    match job {
        ShellJob::Open(p) if is_shortcut(&p) => match sh.shortcut_folder(&p) {
            Some(dir) => Ok(go(dir)),
            None => sh.open(&p).map(|()| None),
        },
        ShellJob::Open(p) if sh.needs_exec_bit(&p) => Ok(Some(ProviderEvent::NotExecutable { tab, path: p })),
        ShellJob::Open(p) => match sh.open_ask(&p) {
            Some(ask) => Ok(Some(ProviderEvent::OpenAsk { tab, path: p, ask })),
            None => sh.open(&p).map(|()| None),
        },
        ShellJob::Access(id, items) => Ok(sh.access(&items).map(|(items, accounts)| ProviderEvent::Access { tab, id, items, accounts })),
        ShellJob::Launch(Launch::Mount(device)) => sh.mount(&device).map(go),
        ShellJob::Launch(Launch::Unlock { device, passphrase }) => match sh.unlock(&device, &passphrase.0) {
            Err(e) if e.wrong_passphrase => Ok(Some(ProviderEvent::WrongPassphrase { tab, device })),
            done => done.map(go),
        },
        ShellJob::Launch(Launch::ConnectServer(uri)) => sh.connect(&uri).map(go),
        ShellJob::Launch(Launch::Reveal { item, new_tab }) => match real_path(sh, &item) {
            Some(path) => Ok(Some(ProviderEvent::Reveal { tab, path, new_tab })),
            None => Err(PlatformError::new(-1, "The target of this item cannot be found")),
        },
        ShellJob::Launch(l) => sh.launch(&l).map(|()| None),
    }
}

impl Provider for LocalProvider {
    fn submit(&self, req: ProviderRequest) {
        let pending = || self.pending_watch.lock().unwrap_or_else(|e| e.into_inner());
        let _ = match req {
            ProviderRequest::List { tab, gen, path, view, case, out, cancel } => {
                let watch = pending().remove(&tab).filter(|(g, _)| *g == gen).map(|(_, p)| p);
                let job = ListJob { tab, gen, path, view, case, out, cancel, watch, tags: self.tags.get(), picker_mime: self.picker_mime };
                if matches!(job.path.kind(), PathKind::Unc | PathKind::Shell) {
                    if !job.cancel.is_current(job.gen) {
                        return;
                    }
                    list_remote(self.measure_fs.clone(), job, self.watch.clone(), self.measure_wake.clone(), REMOTE_TIMEOUT)
                } else {
                    self.jobs.send(job).map_err(drop)
                }
            }
            ProviderRequest::DirSizes { tab, gen, dir, items, cancel, allowed } => self.sizes.send(SizesJob { tab, gen, dir, items, cancel, allowed }).map_err(drop),
            ProviderRequest::Watch { tab, gen, path: Some(path) } => {
                pending().insert(tab, (gen, path));
                Ok(())
            }
            ProviderRequest::Watch { tab, gen, path: None } => {
                pending().remove(&tab);
                self.watch.send(WatchCmd::Stop { tab, gen }).map_err(drop)
            }
            ProviderRequest::Op { tab, id, op, ctl } => self.ops.send(OpMsg { tab, id, op, ctl }).map_err(drop),
            ProviderRequest::Open { tab, path } => self.shell.send((tab, ShellJob::Open(path))).map_err(drop),
            ProviderRequest::Launch { tab, launch } => self.shell.send((tab, ShellJob::Launch(launch))).map_err(drop),
            ProviderRequest::Access { tab, id, items } => self.shell.send((tab, ShellJob::Access(id, items))).map_err(drop),
            ProviderRequest::Hash { tab, id, file, kinds, ctl } => self.hashes.send(HashMsg { tab, id, file, kinds, ctl }).map_err(drop),
            ProviderRequest::Measure { tab, id, items, ctl } => {
                let (fs, reply) = (self.measure_fs.clone(), Reply { tab, id, events: self.measure_events.clone(), wake: self.measure_wake.clone() });
                spawn(format!("flit-measure-{id}"), move || {
                    let keep_going = || !ctl.is_cancelled();
                    let totals = fs.measure(&items, &keep_going, &mut |t| reply.send(ProviderEvent::Measured { tab, id, totals: *t, file_system: None, done: false }));
                    if keep_going() {
                        reply.send(ProviderEvent::Measured { tab, id, totals, file_system: items.first().and_then(|(p, _)| fs.file_system(p)), done: true });
                    }
                })
                .map_err(drop)
            }
        };
    }
}

fn same_dir(item: &FsPath, dir: &FsPath) -> bool {
    item.parent().is_some_and(|p| p.as_bytes().eq_ignore_ascii_case(dir.as_bytes()))
}

fn resolve_paste<S: FileOps>(sh: &mut S, op: FileOp) -> Result<(FileOp, bool), OpError> {
    Ok(match op {
        FileOp::Paste { dest } => match sh.clipboard_files() {
            Ok((items, true)) => (FileOp::Move { items: items.into_iter().filter(|i| !same_dir(i, &dest)).collect(), dest }, true),
            Ok((items, false)) => (FileOp::Copy { items, dest }, false),
            Err(_) if sh.clipboard_content() => (FileOp::Paste { dest }, false),
            Err(e) => match sh.clipboard_data(&dest) {
                Some(op) => (op, false),
                None => return Err(e.operation_error()),
            },
        },
        FileOp::PasteLink { dest } => (FileOp::Link { items: sh.clipboard_files().map_err(|e| e.operation_error())?.0, dest }, false),
        FileOp::PasteLinkAs { dest, kind } => (FileOp::LinkAs { items: sh.clipboard_files().map_err(|e| e.operation_error())?.0, dest, kind }, false),
        op => (op, false),
    })
}

type Finished = (Option<OpError>, Option<OpReport>, Vec<FsPath>);

fn perform<S: FileOps>(sh: &mut S, op: FileOp, cut: bool, job: &Job) -> Finished {
    if matches!(&op, FileOp::Move { items, .. } if items.is_empty()) {
        return (None, Some(OpReport::new(op, Vec::new())), Vec::new());
    }
    let fs = sh.undo_fs();
    if let Some(replay) = job.ctl().replay() {
        let (out, next) = crate::replay::run(sh, replay, fs, job);
        let mut report = OpReport::new(op, out.items);
        report.undo.checked = next;
        return (out.error.map(|e| e.operation_error()), Some(report), Vec::new());
    }
    let out = match &op {
        FileOp::Segments { source, dest, part_size } => crate::segments::run(sh, source, dest, *part_size, job),
        _ => crate::dedup::run(sh, &op, job).unwrap_or_else(|| sh.file_op(&op, job)),
    };
    if cut && out.error.is_none() {
        sh.clear_clipboard();
    }
    let untrashable = out.error.as_ref().map(|e| e.untrashable.clone()).unwrap_or_default();
    (out.error.map(|e| e.operation_error()), Some(crate::replay::report(op, out.items, fs, job)), untrashable)
}

#[cfg(test)]
fn run_op<S: FileOps>(sh: &mut S, op: FileOp) -> (Option<String>, Option<OpReport>) {
    match resolve_paste(sh, op) {
        Ok((op, cut)) => {
            let (error, report, _) = perform(sh, op, cut, &Job::detached(flit_core::provider::Resolve::Skip));
            (error.map(|e| e.message), report)
        }
        Err(e) => (Some(e.message), None),
    }
}

pub(crate) const REMOTE_TIMEOUT: Duration = Duration::from_secs(15);

fn list_remote(fs: Arc<dyn Fs>, mut job: ListJob, watch: Sender<WatchCmd>, wake: Wake, timeout: Duration) -> Result<(), ()> {
    let (tab, gen, cancel, out, path, view, case) = (job.tab, job.gen, job.cancel.clone(), job.out.clone(), job.path.clone(), job.view, job.case);
    let arm = job.watch.take();
    let heard = Arc::new(Mutex::new(false));
    let (finished, done) = bounded::<()>(1);
    let response = heard.clone();
    let worker_wake = wake.clone();
    let arm_cancel = cancel.clone();
    #[cfg(test)]
    let delay = tests::DELAY_TIMEOUT.take();
    let report = move |error, elapsed| {
        if !cancel.is_current(gen) {
            return;
        }
        let failure = snapshot(gen, &path, Listing::default(), SortKeys::new(case), view, true, Some(error), elapsed);
        #[cfg(test)]
        if let Some((started, paused)) = &delay {
            started.send(()).unwrap();
            paused.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        {
            let mut heard = heard.lock().unwrap_or_else(|e| e.into_inner());
            if *heard || !cancel.is_current(gen) {
                return;
            }
            *heard = true;
            out.publish(failure);
        }
        wake();
    };
    let failed = |e: PlatformError| {
        tracing::warn!("cannot start network listing: {e}");
        report(FsError { kind: FsErrorKind::Unavailable, code: e.code }, Duration::ZERO);
    };
    let watchdog = report.clone();
    spawn("flit-fs-remote-watchdog".into(), move || match done.recv_timeout(timeout) {
        Ok(()) => {}
        Err(crossbeam_channel::RecvTimeoutError::Timeout) => watchdog(FsError::not_responding(), timeout),
        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => watchdog(FsError { kind: FsErrorKind::Unavailable, code: -1 }, Duration::ZERO),
    })
    .map_err(failed)?;
    spawn("flit-fs-remote".into(), move || {
        let publish = |snap| {
            {
                let mut heard = response.lock().unwrap_or_else(|e| e.into_inner());
                if !job.cancel.is_current(gen) {
                    return;
                }
                *heard = true;
                job.out.publish(snap);
            }
            worker_wake();
        };
        let mut partial = None;
        let send = |snap: Arc<DirSnapshot>| {
            if cfg!(panic = "unwind") {
                partial = (!snap.done).then(|| snap.clone());
            }
            publish(snap);
        };
        let run = || list_with_publish(&*fs, gen, &job.path, view, case, job.tags, &job.out, &job.cancel, send, job.picker_mime);
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            if let Some(mut snap) = partial.filter(|_| job.cancel.is_current(gen)) {
                let listing = Arc::make_mut(&mut snap);
                listing.done = true;
                listing.error = Some(FsError { kind: FsErrorKind::Unavailable, code: -1 });
                publish(snap);
            }
            std::panic::resume_unwind(payload);
        }
        if let Some(dir) = arm.filter(|_| arm_cancel.is_current(gen)) {
            let (armed, _) = bounded(1);
            let _ = watch.send(WatchCmd::Arm { tab, gen, path: dir, cancel: arm_cancel, armed });
        }
        let _ = finished.send(());
    })
    .map_err(failed)
}

fn run_list<F: Fs + ?Sized>(fs: &F, job: ListJob, watch: &Sender<WatchCmd>, wake: &Wake) {
    let ListJob { tab, gen, path, view, case, out, cancel, watch: arm, tags, picker_mime } = job;
    if !cancel.is_current(gen) {
        return;
    }
    if let Some(dir) = arm {
        let (armed, wait) = bounded(1);
        if watch.send(WatchCmd::Arm { tab, gen, path: dir, cancel: cancel.clone(), armed }).is_ok() {
            let _ = wait.recv();
        }
    }
    list(fs, gen, &path, view, case, tags, &out, &cancel, wake, picker_mime);
}

fn run_sizes<F: Fs>(fs: &F, job: SizesJob, events: &Sender<ProviderEvent>, wake: &Wake, progress: &Progress) {
    let SizesJob { tab, gen, dir, mut items, cancel, allowed } = job;
    if !cancel.is_current(gen) {
        return;
    }
    let mut skipped = Vec::new();
    let classify = |path: &FsPath| {
        if path.is_network() || fs.remote(path) {
            2
        } else if fs.seek_penalty(path) == Some(true) {
            1
        } else {
            0
        }
    };
    let mut dir_kind = None;
    if allowed != [true; 3] {
        items.retain(|(i, name)| {
            if !cancel.is_current(gen) {
                return false;
            }
            progress.record();
            let path = dir.join(name);
            let kind = if fs.same_volume(&dir, &path) { *dir_kind.get_or_insert_with(|| classify(&dir)) } else { classify(&path) };
            if !allowed[kind] {
                skipped.push(*i);
            }
            allowed[kind]
        });
        if !cancel.is_current(gen) {
            return;
        }
    }
    if !skipped.is_empty() {
        let _ = events.send(ProviderEvent::SizesSkipped { tab, gen, items: skipped });
        wake();
    }
    if items.is_empty() {
        return;
    }
    let keep_going = || {
        progress.record();
        cancel.is_current(gen)
    };
    fs.dir_sizes(&dir, &items, &keep_going, &|idx, stats| {
        if keep_going() {
            let _ = events.send(ProviderEvent::DirSize { tab, gen, idx, stats });
            wake();
        }
    });
}

pub(crate) fn dir_sizes<F: Fs + ?Sized>(fs: &F, dir: &FsPath, items: &[(u32, Vec<u8>)], keep_going: &(dyn Fn() -> bool + Sync), report: &(dyn Fn(u32, DirStats) + Sync)) {
    let one = |(idx, name): &(u32, Vec<u8>)| {
        if keep_going() {
            report(*idx, tree_stats(fs, &dir.join(name), keep_going));
        }
    };
    if fs.seek_penalty(dir) == Some(true) {
        items.iter().for_each(one);
    } else {
        items.par_iter().for_each(one);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn snapshot(gen: u64, path: &FsPath, listing: Listing, keys: SortKeys, view: ViewSpec, done: bool, error: Option<FsError>, elapsed: Duration) -> Arc<DirSnapshot> {
    let mut order = Vec::new();
    sort::sort(&listing, &keys, view, &mut order);
    if done && order.capacity() - order.len() >= 4096.max(order.len() / 4) {
        order.shrink_to_fit();
    }
    Arc::new(DirSnapshot { gen, path: path.clone(), listing, keys, order, view, done, error, elapsed })
}

pub(crate) const LABEL_CANDIDATES: usize = 64;

fn localize<F: Fs + ?Sized>(fs: &F, path: &FsPath, listing: &mut Listing, keys: &mut SortKeys, current: impl Fn() -> bool) {
    if path.kind() != PathKind::Drive || fs.remote(path) {
        return;
    }
    let ancestors = std::iter::successors(Some(path.clone()), FsPath::parent).take_while(|d| d.kind() == PathKind::Drive && !d.is_root());
    for dir in ancestors.filter(|d| !desktop_ini::known(d)) {
        if !current() {
            return;
        }
        desktop_ini::remember(&dir, fs.localized_name(&dir).as_deref());
    }
    let special = |i: u32| {
        let a = listing.entries[i as usize].attrs;
        a & attr::DIR != 0 && a & (attr::READONLY | attr::SYSTEM) != 0 && a & (attr::NESTED | attr::STREAM | attr::DELETED | attr::VOLUME) == 0
    };
    let candidates: Vec<u32> = (0..listing.len() as u32).filter(|&i| special(i)).take(LABEL_CANDIDATES + 1).collect();
    if candidates.len() > LABEL_CANDIDATES {
        return;
    }
    for i in candidates {
        if !current() {
            return;
        }
        let dir = path.join(listing.name(i));
        let label = fs.localized_name(&dir);
        desktop_ini::remember(&dir, label.as_deref());
        if let Some(label) = label {
            listing.set_label(i, &label);
        }
    }
    keys.relabel(listing);
}

#[allow(clippy::too_many_arguments)]
fn list<F: Fs + ?Sized>(fs: &F, gen: u64, path: &FsPath, view: ViewSpec, case: CaseMode, tags: Arc<Tags>, out: &SnapshotSlot, cancel: &GenToken, wake: &Wake, picker_mime: Option<PickerMime>) {
    let publish = |snap| {
        out.publish(snap);
        wake();
    };
    list_with_publish(fs, gen, path, view, case, tags, out, cancel, publish, picker_mime);
}

#[allow(clippy::too_many_arguments)]
fn list_with_publish<F: Fs + ?Sized>(fs: &F, gen: u64, path: &FsPath, view: ViewSpec, case: CaseMode, tags: Arc<Tags>, out: &SnapshotSlot, cancel: &GenToken, mut publish: impl FnMut(Arc<DirSnapshot>), picker_mime: Option<PickerMime>) {
    if !cancel.is_current(gen) {
        return;
    }
    let start = Instant::now();
    if out.wants_kind(gen) {
        out.set_kind(gen, fs.desktop_ini(path).map_or(FolderKind::Unknown, |d| d.kind));
    }
    let mut next_partial = start;
    let mut mime_types = flit_core::hash::FxHashMap::default();
    let mut classified = 0;
    let mut fill_mime = |listing: &mut Listing| {
        let Some(classify) = picker_mime else { return };
        for i in classified..listing.len() as u32 {
            if !cancel.is_current(gen) {
                return;
            }
            if !listing.entries[i as usize].is_dir() {
                let folder = listing.folder(i);
                let file = if folder.is_empty() { path.join(listing.name(i)) } else { path.join(folder).join(listing.name(i)) };
                if let Some(mime) = classify(&file) {
                    mime_types.insert(i, mime);
                }
            }
        }
        classified = listing.len() as u32;
        listing.picker_mime.clone_from(&mime_types);
    };
    let mut on_batch = |b: &ListingBuilder<'_>| {
        if !cancel.is_current(gen) {
            return false;
        }
        let began = Instant::now();
        if began >= next_partial {
            let mut listing = b.listing.clone();
            fill_mime(&mut listing);
            let snap = snapshot(gen, path, listing, b.keys.clone(), view, false, None, start.elapsed());
            if cancel.is_current(gen) {
                publish(snap);
            }
            let done = Instant::now();
            next_partial = done + PARTIAL_EVERY.max((done - began) * PARTIAL_COST_FACTOR);
        }
        true
    };
    let mut b = ListingBuilder::new(case, &mut on_batch).with_tags(tags).with_streams(view.show_streams).with_labels(true);
    b.listing.volume = fs.volume_size(path);
    let result = fs.read_dir(path, &mut b);
    if !cancel.is_current(gen) {
        return;
    }
    if let Err(e) = &result {
        tracing::warn!("cannot list {}: {e}", path.display());
    }
    if view.deep && result.is_ok() && matches!(path.kind(), PathKind::Drive | PathKind::Unc | PathKind::Verbatim | PathKind::Unix) {
        fs.read_deep(path, &mut b, &|| cancel.is_current(gen));
    }
    let mut listing = std::mem::take(&mut b.listing);
    let mut keys = std::mem::replace(&mut b.keys, SortKeys::new(case));
    drop(b);
    fill_mime(&mut listing);
    if result.is_ok() && cancel.is_current(gen) {
        localize(fs, path, &mut listing, &mut keys, || cancel.is_current(gen));
    }
    if !cancel.is_current(gen) {
        return;
    }
    listing.shrink();
    keys.shrink();
    if cancel.is_current(gen) {
        let snap = snapshot(gen, path, listing, keys, view, true, result.err(), start.elapsed());
        if cancel.is_current(gen) {
            publish(snap);
        }
    }
}

const MEASURE_REPORT_EVERY: Duration = Duration::from_millis(200);

fn on_disk(size: u64, cluster: u64) -> u64 {
    if cluster == 0 {
        0
    } else {
        size.div_ceil(cluster).saturating_mul(cluster)
    }
}

fn accessed(path: &FsPath) -> i64 {
    std::fs::metadata(crate::std_path(path)).and_then(|m| m.accessed()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| (d.as_secs() as i64 + 11_644_473_600) * 10_000_000 + d.subsec_nanos() as i64 / 100)
}

fn file_size<F: Fs + ?Sized>(fs: &F, file: &FsPath) -> Option<u64> {
    let parent = file.parent()?;
    let mut each_batch = |_: &ListingBuilder<'_>| true;
    let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut each_batch);
    fs.read_dir(&parent, &mut b).ok()?;
    let l = &b.listing;
    (0..l.len() as u32).find(|&i| l.name(i) == file.file_name()).map(|i| l.entries[i as usize]).filter(|e| !e.is_dir()).map(|e| e.size)
}

pub fn measure<F: Fs + ?Sized>(fs: &F, items: &[(FsPath, Option<u64>)], keep_going: &dyn Fn() -> bool, report: &mut dyn FnMut(&Totals)) -> Totals {
    let mut t = Totals { accessed: items.first().map_or(0, |(p, _)| accessed(p)), ..Totals::default() };
    let mut clusters: HashMap<Vec<u8>, u64> = HashMap::new();
    let mut cluster = |p: &FsPath| *clusters.entry(fs.volume_key(p)).or_insert_with(|| fs.cluster_size(p));
    let mut last = Instant::now();
    for (root, size) in items {
        let found = flit_core::archive::split(root);
        let packed = found.is_some();
        if let Some(size) = size {
            t.size = t.size.saturating_add(*size);
            if found.is_none_or(|(_, inner)| inner.is_empty()) {
                t.on_disk = t.on_disk.saturating_add(on_disk(*size, cluster(root)));
            }
            continue;
        }
        let unit = if packed { 0 } else { cluster(root) };
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            if !keep_going() {
                return t;
            }
            let mut each_batch = |_: &ListingBuilder<'_>| keep_going();
            let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut each_batch);
            if fs.read_dir(&dir, &mut b).is_err() {
                if let Some(size) = (!packed && dir == *root).then(|| file_size(fs, root)).flatten() {
                    t.size = t.size.saturating_add(size);
                    t.on_disk = t.on_disk.saturating_add(on_disk(size, unit));
                }
                continue;
            }
            let l = &b.listing;
            for i in 0..l.len() as u32 {
                let e = &l.entries[i as usize];
                if e.is_dir() {
                    t.folders += 1;
                    if e.attrs & attr::LINK == 0 {
                        stack.push(dir.join(l.name(i)));
                    }
                } else if e.attrs & attr::STREAM == 0 {
                    t.files += 1;
                    if packed {
                        t.unpacked = t.unpacked.saturating_add(e.size);
                    } else {
                        t.size = t.size.saturating_add(e.size);
                        t.on_disk = t.on_disk.saturating_add(on_disk(e.size, unit));
                    }
                }
            }
            if last.elapsed() >= MEASURE_REPORT_EVERY {
                last = Instant::now();
                report(&t);
            }
        }
    }
    t
}

pub fn read_deep<F: Fs + ?Sized>(fs: &F, root: &FsPath, b: &mut ListingBuilder<'_>, keep_going: &dyn Fn() -> bool) {
    let sep = flit_core::view::separator(root.kind());
    let case = b.keys.case();
    let l = &b.listing;
    let mut stack: Vec<Vec<u8>> = (0..l.len() as u32).filter(|&i| l.entries[i as usize].attrs & (attr::DIR | attr::LINK | attr::NESTED) == attr::DIR).map(|i| l.name(i).to_vec()).collect();
    while let Some(rel) = stack.pop() {
        if !keep_going() {
            return;
        }
        let mut each_batch = |_: &ListingBuilder<'_>| keep_going();
        let mut sub = ListingBuilder::new(case, &mut each_batch);
        if fs.read_dir(&root.join(&rel), &mut sub).is_err() {
            continue;
        }
        let l = &sub.listing;
        for k in 0..l.len() as u32 {
            let e = l.entries[k as usize];
            if e.attrs & attr::STREAM != 0 {
                continue;
            }
            b.push_nested(l.name(k), e.meta(), e.accessed, &rel);
            if e.attrs & (attr::DIR | attr::LINK) == attr::DIR {
                let mut child = rel.clone();
                child.push(sep);
                child.extend_from_slice(l.name(k));
                stack.push(child);
            }
        }
        if !b.batch_done() {
            return;
        }
    }
}

fn tree_stats<F: Fs + ?Sized>(fs: &F, root: &FsPath, keep_going: &(dyn Fn() -> bool + Sync)) -> DirStats {
    let mut s = DirStats::default();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let mut each_batch = |_: &ListingBuilder<'_>| keep_going();
        let mut b = ListingBuilder::new(CaseMode::Sensitive, &mut each_batch);
        if fs.read_background_dir(&dir, &mut b).is_err() {
            s.partial |= keep_going();
            continue;
        }
        if !keep_going() {
            continue;
        }
        let l = &b.listing;
        for i in 0..l.len() as u32 {
            let e = &l.entries[i as usize];
            if e.is_dir() {
                s.folders = s.folders.saturating_add(1);
                if e.attrs & attr::LINK == 0 {
                    stack.push(dir.join(l.name(i)));
                }
            } else if e.attrs & attr::STREAM == 0 {
                s.add(DirStats { size: e.size, files: 1, ..Default::default() });
            }
        }
    }
    s
}

pub fn via_unc(distro: &str, req: ProviderRequest) -> Option<ProviderRequest> {
    let unc = |path: &FsPath| Location::Wsl { distro: distro.to_owned(), path: path.clone() }.to_windows();
    Some(match req {
        ProviderRequest::List { tab, gen, path, view, case, out, cancel } => match unc(&path) {
            Some(path) => ProviderRequest::List { tab, gen, path, view, case, out, cancel },
            None => {
                let error = FsError { kind: FsErrorKind::Unavailable, code: 0 };
                out.publish(snapshot(gen, &path, Listing::default(), SortKeys::new(case), view, true, Some(error), Duration::ZERO));
                return None;
            }
        },
        ProviderRequest::Watch { tab, gen, path } => ProviderRequest::Watch { tab, gen, path: path.and_then(|p| unc(&p)) },
        ProviderRequest::DirSizes { tab, gen, dir, items, cancel, allowed } => ProviderRequest::DirSizes { tab, gen, dir: unc(&dir)?, items, cancel, allowed },
        ProviderRequest::Op { tab, id, op, ctl } => ProviderRequest::Op { tab, id, op: op.map_paths(unc)?, ctl },
        ProviderRequest::Open { tab, path } => ProviderRequest::Open { tab, path: unc(&path)? },
        ProviderRequest::Launch { tab, launch } => ProviderRequest::Launch { tab, launch: launch.map_paths(unc)? },
        ProviderRequest::Hash { tab, id, file, kinds, ctl } => ProviderRequest::Hash { tab, id, file: unc(&file)?, kinds, ctl },
        ProviderRequest::Measure { tab, id, items, ctl } => ProviderRequest::Measure { tab, id, items: items.into_iter().map(|(p, s)| unc(&p).map(|p| (p, s))).collect::<Option<_>>()?, ctl },
        ProviderRequest::Access { tab, id, items } => ProviderRequest::Access { tab, id, items: items.iter().map(unc).collect::<Option<_>>()? },
    })
}

#[cfg(test)]
#[path = "../test/local.rs"]
mod tests;
