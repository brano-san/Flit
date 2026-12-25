use crate::fs::{dir_sizes, fs_error, host, scan, stat_path};
use crate::inotify::{Notice, Notify};
use crate::ops;
use crate::trash::Trash;
use crossbeam_channel::{unbounded, Sender};
use flit_core::i18n::{Lang, S};
use flit_core::listing::DirStats;
use flit_core::provider::{FileOp, OpCtl, OpError};
use flit_core::undo::Step;
use flit_core::{FsError, FsErrorKind, FsPath};
use flit_platform::path_queue::PathQueue;
use flit_platform::{replay, FileOps, Job, OpOutcome, PlatformError, OPS_GRACE};
use flit_proto::listing::{check_name, EntryBatch};
use flit_proto::provider::{check_replay, Event, ReqId, Request, Undo, VERSION};
use flit_proto::transport::{encode, encode_limited, read_frame, read_hello, Hello, ProtoError, Protocol, MAX_FRAME};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const BATCH_EVERY: Duration = Duration::from_millis(16);
const BATCH_MAX: usize = 4096;
const FLUSH_BYTES: usize = 1 << 20;
const UNAVAILABLE: FsError = FsError { kind: FsErrorKind::Unavailable, code: 0 };

pub fn hello(build: String) -> Hello {
    Hello { build, ..Hello::new(Protocol::Provider, VERSION) }
}

#[derive(Clone)]
struct Ctx {
    events: Sender<Event>,
    reads: Arc<Mutex<HashMap<ReqId, Arc<AtomicBool>>>>,
    ops: Arc<Mutex<HashMap<ReqId, OpCtl>>>,
    paths: Arc<PathQueue>,
    trash: Arc<Option<Trash>>,
    lang: Arc<Mutex<Lang>>,
}

impl Ctx {
    fn send(&self, ev: Event) {
        let _ = self.events.send(ev);
    }

    fn ops(&self) -> MutexGuard<'_, HashMap<ReqId, OpCtl>> {
        self.ops.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start_read(&self, id: ReqId) -> Arc<AtomicBool> {
        let cancelled = Arc::new(AtomicBool::new(false));
        if let Some(previous) = self.reads.lock().unwrap_or_else(|e| e.into_inner()).insert(id, cancelled.clone()) {
            previous.store(true, Ordering::Relaxed);
        }
        cancelled
    }

    fn finish(&self, id: ReqId, cancelled: &AtomicBool) -> bool {
        let mut reads = self.reads.lock().unwrap_or_else(|e| e.into_inner());
        if cancelled.load(Ordering::Relaxed) {
            return false;
        }
        reads.remove(&id).is_some()
    }

    fn lang(&self) -> Lang {
        *self.lang.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn cancel(&self, id: ReqId) {
        if let Some(cancelled) = self.reads.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
struct Reports {
    parts: HashMap<ReqId, Vec<Event>>,
    failed: std::collections::HashSet<ReqId>,
}

impl Reports {
    fn append(&mut self, ev: Event, buf: &mut Vec<u8>, limit: usize) -> Result<(), (Option<ReqId>, ProtoError)> {
        let id = match &ev {
            Event::OpPerformed { id, .. } | Event::OpReplaced { id, .. } | Event::OpUndo { id, .. } => {
                if !self.failed.contains(id) {
                    self.parts.entry(*id).or_default().push(ev);
                }
                return Ok(());
            }
            Event::OpDone { id, .. } => {
                if self.failed.remove(id) {
                    return Ok(());
                }
                let start = buf.len();
                let parts = self.parts.remove(id).unwrap_or_default();
                for part in parts.iter().chain([&ev]) {
                    if let Err(e) = encode_limited(part, buf, limit) {
                        buf.truncate(start);
                        return Err((Some(*id), e));
                    }
                }
                return Ok(());
            }
            Event::OpProgress { id, .. } | Event::OpConflict { id, .. } | Event::OpConflicts { id, .. } | Event::OpFailure { id, .. } => *id,
            _ => return encode_limited(&ev, buf, limit).map_err(|e| (None, e)),
        };
        if !self.failed.contains(&id) {
            if let Err(e) = encode_limited(&ev, buf, limit) {
                self.failed.insert(id);
                self.parts.remove(&id);
                return Err((Some(id), e));
            }
        }
        Ok(())
    }
}

fn write_loop(mut output: impl Write, ours: Hello, events: crossbeam_channel::Receiver<Event>, ops: &Mutex<HashMap<ReqId, OpCtl>>, lang: &Mutex<Lang>, limit: usize) {
    let mut reports = Reports::default();
    let mut buf = Vec::new();
    if encode(&ours, &mut buf).is_err() || output.write_all(&buf).and_then(|()| output.flush()).is_err() {
        return;
    }
    while let Ok(ev) = events.recv() {
        buf.clear();
        for ev in std::iter::once(ev).chain(events.try_iter()) {
            if let Err((id, e)) = reports.append(ev, &mut buf, limit) {
                eprintln!("flit-wsl-agent: cannot encode event: {e}");
                if let Some(id) = id {
                    if let Some(ctl) = ops.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
                        ctl.cancel();
                    }
                    let message = S::ErrorsOpsReportTooLarge.in_lang(*lang.lock().unwrap_or_else(|e| e.into_inner()));
                    let failed = Event::OpDone { id, error: Some(message.into()), items: Vec::new() };
                    if let Err(e) = encode(&failed, &mut buf) {
                        eprintln!("flit-wsl-agent: cannot encode terminal error: {e}");
                        return;
                    }
                }
            }
            if buf.len() >= FLUSH_BYTES {
                break;
            }
        }
        if output.write_all(&buf).and_then(|()| output.flush()).is_err() {
            return;
        }
    }
}

fn list(ctx: &Ctx, id: ReqId, path: &FsPath, cancelled: &AtomicBool) {
    let Some(dir) = host(path) else {
        if ctx.finish(id, cancelled) {
            ctx.send(Event::ListDone { id, error: Some(UNAVAILABLE) });
        }
        return;
    };
    let mut batch = EntryBatch::default();
    let mut last = Instant::now();
    let result = scan(dir, |name, meta| {
        batch.push(name, meta);
        if batch.len() >= BATCH_MAX || (batch.len() % 64 == 0 && last.elapsed() >= BATCH_EVERY) {
            if cancelled.load(Ordering::Relaxed) {
                return false;
            }
            ctx.send(Event::Entries { id, batch: std::mem::take(&mut batch) });
            last = Instant::now();
        }
        true
    });
    if ctx.finish(id, cancelled) {
        if !batch.is_empty() {
            ctx.send(Event::Entries { id, batch });
        }
        ctx.send(Event::ListDone { id, error: result.err().map(|e| fs_error(&e)) });
    }
}

fn sizes(ctx: &Ctx, id: ReqId, dir: &FsPath, items: Vec<(u32, Vec<u8>)>, cancelled: &AtomicBool) {
    let Some(root) = host(dir) else { return items.iter().for_each(|(idx, _)| ctx.send(Event::DirSize { id, idx: *idx, stats: DirStats::default() })) };
    let (valid, invalid): (Vec<_>, Vec<_>) = items.into_iter().partition(|(_, name)| check_name(name, false).is_ok());
    for (idx, name) in invalid {
        eprintln!("flit-wsl-agent: refused folder size of {:?}", String::from_utf8_lossy(&name));
        ctx.send(Event::DirSize { id, idx, stats: DirStats::default() });
    }
    let valid: Vec<(u32, PathBuf)> = valid.into_iter().map(|(i, n)| (i, PathBuf::from(OsStr::from_bytes(&n)))).collect();
    let keep_going = || !cancelled.load(Ordering::Relaxed);
    dir_sizes(root, &valid, &keep_going, &|idx, stats| ctx.send(Event::DirSize { id, idx, stats }));
}

struct AgentOps<'a> {
    trash: Option<&'a Trash>,
    lang: Lang,
}

impl FileOps for AgentOps<'_> {
    fn file_op(&mut self, op: &FileOp, job: &Job) -> OpOutcome {
        ops::run_in(op, job, self.trash, self.lang)
    }

    fn can_restore(&self, backup: &FsPath, original: &FsPath) -> bool {
        self.trash.zip(host(backup)).zip(host(original)).is_some_and(|((trash, backup), original)| trash.entry(backup).is_ok_and(|(_, stored)| crate::trash::same_origin(&stored, original)))
    }

    fn clipboard_files(&mut self) -> Result<(Vec<FsPath>, Option<u64>), PlatformError> {
        Err(PlatformError::unsupported("clipboard"))
    }

    fn clear_clipboard(&mut self, _cut: u64) {}
}

fn job(ctx: &Ctx, id: ReqId, ctl: OpCtl) -> Job {
    let (progress, conflict, failure) = (ctx.events.clone(), ctx.events.clone(), ctx.events.clone());
    Job::asking(
        ctl,
        Box::new(move |p| {
            let _ = progress.send(Event::OpProgress { id, progress: p });
        }),
        Box::new(move |c| {
            let _ = conflict.send(Event::OpConflict { id, conflict: c });
        }),
        Box::new(move |f| {
            let _ = failure.send(Event::OpFailure { id, failure: f });
        }),
    )
}

fn end_op(ctx: &Ctx, id: ReqId, error: OpError) {
    ctx.ops().remove(&id);
    ctx.send(Event::OpDone { id, error: Some(error), items: Vec::new() });
}

fn cancelled() -> OpError {
    OpError::new(flit_platform::PlatformErrorKind::Cancelled, flit_platform::CANCELLED)
}

fn op(ctx: &Ctx, id: ReqId, op: &FileOp, job: &Job) {
    let mut agent = AgentOps { trash: ctx.trash.as_ref().as_ref(), lang: ctx.lang() };
    let (out, next) = if let Some(plan) = job.ctl().replay() {
        replay::run(&mut agent, plan, Some(ops::undo_fs()), job)
    } else {
        let reviewed = !matches!(op, FileOp::Rename { .. });
        let prepared = if job.ctl().includes_companions() { job.prepare_companions(&crate::LinuxFs, op.clone()) } else { Ok(op.clone()) };
        let op = match prepared {
            Ok(op) => op,
            Err(error) => return end_op(ctx, id, if job.cancelled() { cancelled() } else { error.into() }),
        };
        let conflicts = if reviewed { flit_platform::conflicts::collect(&crate::LinuxFs, &op, job.ctl()) } else { Vec::new() };
        if !review_conflicts(id, conflicts, job.ctl(), |event| ctx.send(event)) {
            return end_op(ctx, id, cancelled());
        }
        let out = agent.file_op(&op, job);
        let report = replay::report(op.clone(), out.items, Some(ops::undo_fs()), job);
        if report.op != op {
            ctx.send(Event::OpPerformed { id, op: report.op });
        }
        if !report.undo.replaced.is_empty() {
            ctx.send(Event::OpReplaced { id, targets: report.undo.replaced });
        }
        (OpOutcome { items: report.items, error: out.error }, report.undo.checked)
    };
    ctx.ops().remove(&id);
    if let Some(step) = next {
        let undo = match step {
            Step::Checked(plan) => Undo::Checked(plan),
            Step::Refuse(reason) if reason == S::ErrorsOpsUndoBackup.en() => Undo::BackupUnavailable,
            Step::Refuse(reason) if reason == S::ErrorsOpsNotRecycled.en() => Undo::NotRecycled,
            Step::Refuse(reason) if reason == S::ErrorsOpsUndoStamp.en() => Undo::StampUnavailable,
            _ => Undo::Unavailable,
        };
        ctx.send(Event::OpUndo { id, undo });
    }
    ctx.send(Event::OpDone { id, error: out.error.map(|e| OpError::new(e.kind, e.message)), items: out.items });
}

fn review_conflicts(id: ReqId, conflicts: Vec<flit_core::provider::Conflict>, ctl: &OpCtl, send: impl FnOnce(Event)) -> bool {
    if conflicts.is_empty() || ctl.is_cancelled() {
        return !ctl.is_cancelled();
    }
    let event = Event::OpConflicts { id, conflicts };
    if encode(&event, &mut Vec::new()).is_err() {
        return !ctl.is_cancelled();
    }
    let Event::OpConflicts { conflicts, .. } = event else { unreachable!() };
    ctl.preflight(conflicts, |conflicts| send(Event::OpConflicts { id, conflicts }))
}

fn spawn(name: &str, body: impl FnOnce() + Send + 'static) -> bool {
    #[cfg(test)]
    if name == "flit-agent-sizes" && tests::REJECT_SIZE_WORKER.get() {
        return false;
    }
    match std::thread::Builder::new().name(name.into()).spawn(body) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("flit-wsl-agent: cannot start {name}: {e}");
            false
        }
    }
}

fn watch(notify: Option<&Notify<ReqId>>, id: ReqId, path: &FsPath) {
    let result = match (notify, host(path)) {
        (Some(n), Some(dir)) => n.watch(id, dir),
        (None, _) => Err(io::Error::other("inotify is not available")),
        (_, None) => Err(io::Error::from_raw_os_error(libc::EINVAL)),
    };
    match result {
        Err(e) if e.raw_os_error() == Some(libc::ENOSPC) => eprintln!("flit-wsl-agent: cannot watch {}: fs.inotify.max_user_watches is exhausted", path.display()),
        Err(e) => eprintln!("flit-wsl-agent: cannot watch {}: {e}", path.display()),
        Ok(()) => {}
    }
}

pub fn serve(input: impl Read, output: impl Write + Send + 'static, build: String, trash: Option<Trash>) -> Result<(), ProtoError> {
    serve_with_companions(input, output, build, trash, false)
}

pub fn serve_with_companions(mut input: impl Read, output: impl Write + Send + 'static, build: String, trash: Option<Trash>, companions: bool) -> Result<(), ProtoError> {
    ops::start_pending_recovery();
    let (events, rx) = unbounded();
    let ours = hello(build);
    let theirs = ours.clone();
    let ctx = Ctx { events, reads: Arc::default(), ops: Arc::default(), paths: Arc::default(), trash: Arc::new(trash), lang: Arc::new(Mutex::new(flit_core::i18n::lang())) };
    let (ops, lang) = (ctx.ops.clone(), ctx.lang.clone());
    spawn("flit-agent-out", move || write_loop(output, theirs, rx, &ops, &lang, MAX_FRAME));
    read_hello(&mut input, &ours)?;
    let sink = ctx.events.clone();
    let notify = Notify::new(move |id, notice| {
        let _ = sink.send(match notice {
            Notice::Changes(changes) => Event::Changes { id, changes },
            Notice::Rescan => Event::Rescan { id },
        });
    })
    .map_err(|e| eprintln!("flit-wsl-agent: inotify: {e}"))
    .ok();
    let mut buf = Vec::new();
    let result = loop {
        let req: Request = match read_frame(&mut input, &mut buf) {
            Ok(r) => r,
            Err(ProtoError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => break Ok(()),
            Err(e) => break Err(e),
        };
        let c = ctx.clone();
        match req {
            Request::Shutdown => break Ok(()),
            Request::Cancel { id } => match ctx.ops().get(&id) {
                Some(ctl) => ctl.cancel(),
                None if notify.as_ref().is_some_and(|n| n.unwatch(&id)) => {}
                None => ctx.cancel(id),
            },
            Request::Answer { id, choice, policy } => match (ctx.ops().get(&id), choice) {
                (Some(ctl), Some(choice)) => ctl.settle(choice, policy),
                (Some(ctl), None) => ctl.cancel(),
                (None, _) => {}
            },
            Request::Pause { id, paused } => {
                if let Some(ctl) = ctx.ops().get(&id) {
                    ctl.pause(paused);
                }
            }
            Request::ConflictAnswers { id, choices } => {
                if let Some(ctl) = ctx.ops().get(&id) {
                    if let Some(choices) = choices {
                        ctl.answer_conflicts(choices);
                    } else {
                        ctl.cancel();
                    }
                }
            }
            Request::CopyLimit { id, megabytes_per_second } => {
                if let Some(ctl) = ctx.ops().get(&id) {
                    ctl.set_copy_limit(megabytes_per_second);
                }
            }
            Request::Recover { id, choice, all } => match (ctx.ops().get(&id), choice) {
                (Some(ctl), Some(choice)) => ctl.answer_failure(choice, all),
                (Some(ctl), None) => ctl.cancel(),
                (None, _) => {}
            },
            Request::Watch { id, path } => watch(notify.as_ref(), id, &path),
            Request::Lang { code } => *ctx.lang.lock().unwrap_or_else(|e| e.into_inner()) = Lang::from_code(&code).unwrap_or_default(),
            Request::Stat { id, path } => {
                let result = host(&path).map_or(Err(UNAVAILABLE), |p| stat_path(p).map_err(|e| fs_error(&e)));
                ctx.send(Event::Stat { id, result });
            }
            Request::List { id, path } => {
                let cancelled = ctx.start_read(id);
                if !spawn("flit-agent-list", move || list(&c, id, &path, &cancelled)) {
                    ctx.cancel(id);
                    ctx.send(Event::ListDone { id, error: Some(UNAVAILABLE) });
                }
            }
            Request::DirSizes { id, dir, items } => {
                let cancelled = ctx.start_read(id);
                let indices: Vec<_> = items.iter().map(|(idx, _)| *idx).collect();
                if !spawn("flit-agent-sizes", move || {
                    sizes(&c, id, &dir, items, &cancelled);
                    c.finish(id, &cancelled);
                }) {
                    ctx.cancel(id);
                    for idx in indices {
                        ctx.send(Event::DirSize { id, idx, stats: DirStats { partial: true, ..DirStats::default() } });
                    }
                }
            }
            Request::Op { id, op: o, policy } => {
                let ctl = OpCtl::new(policy);
                if companions {
                    ctl.attach_companions();
                }
                start_op(&ctx, id, o, ctl);
            }
            Request::Replay { id, plan } => {
                if let Err(error) = check_replay(&plan) {
                    ctx.send(Event::OpDone { id, error: Some(error.to_string().into()), items: Vec::new() });
                    continue;
                }
                start_op(&ctx, id, plan.steps[0].clone(), OpCtl::checked(plan));
            }
        }
    };
    for (_, cancelled) in ctx.reads.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        cancelled.store(true, Ordering::Relaxed);
    }
    for ctl in ctx.ops().values() {
        ctl.cancel();
    }
    let end = Instant::now() + OPS_GRACE;
    while !ctx.ops().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    result
}

fn start_op(ctx: &Ctx, id: ReqId, request: FileOp, ctl: OpCtl) {
    ctx.ops().insert(id, ctl.clone());
    let worker = ctx.clone();
    let job = job(ctx, id, ctl);
    let (turn, _) = ctx.paths.accept().reserve(&request, &job);
    let started = spawn("flit-agent-op", move || {
        if turn.wait(&job) {
            op(&worker, id, &request, &job);
        } else {
            end_op(&worker, id, cancelled());
        }
    });
    if !started {
        end_op(ctx, id, "The Linux agent cannot start another operation".into());
    }
}

pub fn own_build() -> String {
    std::fs::read("/proc/self/exe").map(|b| flit_proto::build_id::build_id(&b)).unwrap_or_else(|e| {
        eprintln!("flit-wsl-agent: cannot read /proc/self/exe: {e}");
        String::new()
    })
}

#[cfg(test)]
#[path = "../test/agent.rs"]
mod tests;
