use crate::local::{snapshot, via_unc, PARTIAL_COST_FACTOR, PARTIAL_EVERY};
use crate::{FileOps, PlatformError, Provider, Shell, Wake, CANCELLED};
use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use flit_core::i18n::S;
use flit_core::listing::Listing;
use flit_core::path::PathKind;
use flit_core::provider::{Failure, FileOp, GenToken, OpCtl, OpError, OpId, OpReport, Recover, Resolve, SnapshotSlot};
use flit_core::sort::{SortKeys, ViewSpec};
use flit_core::{FsError, FsErrorKind, FsPath, Location, ProviderEvent, ProviderRequest, TabId};
use flit_core::undo::{self, Step};
use flit_proto::provider::{agent_runs, check_conflict, check_conflicts, check_failure, check_performed, check_replacements, check_report, replay_report_fits, Event, ReqId, Request, Undo, VERSION};
use flit_proto::transport::{read_frame, read_hello, write_frame, write_frame_buffered, Hello, ProtoError, Protocol};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CANCEL_POLL: Duration = Duration::from_millis(50);
pub const OPS_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
pub struct AgentImage {
    pub bytes: &'static [u8],
    pub build: &'static str,
    pub gzip_original_len: Option<usize>,
}

#[derive(Clone, Copy, Default)]
pub struct AgentImages {
    pub x64: Option<AgentImage>,
    pub arm64: Option<AgentImage>,
}

pub struct AgentProcess {
    pub input: Box<dyn Write + Send>,
    pub output: Box<dyn Read + Send>,
    pub stop: Box<dyn FnOnce(Duration) + Send>,
}

pub trait AgentLauncher: Send + 'static {
    fn build(&self) -> &str;
    fn launch(&self) -> io::Result<AgentProcess>;
    fn deliver(&self) -> io::Result<()>;
}

pub type ClipboardFiles = Result<(Vec<FsPath>, Option<u64>), PlatformError>;

#[derive(Clone, Copy)]
pub struct Clipboard {
    pub files: fn() -> ClipboardFiles,
    pub clear: fn(u64),
}

impl Clipboard {
    pub fn of<S: Shell + FileOps>() -> Self {
        Self {
            files: || S::new()?.clipboard_files(),
            clear: |cut| {
                if let Ok(mut s) = S::new() {
                    s.clear_clipboard(cut);
                }
            },
        }
    }
}

impl Default for Clipboard {
    fn default() -> Self {
        Self { files: || Err(PlatformError::unsupported("clipboard")), clear: |_| {} }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub hello: Duration,
    pub idle: Duration,
    pub crash_window: Duration,
    pub max_crashes: usize,
    pub stop_grace: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { hello: Duration::from_secs(15), idle: Duration::from_secs(300), crash_window: Duration::from_secs(300), max_crashes: 3, stop_grace: Duration::from_secs(1) }
    }
}

pub const UNMAPPABLE: &str = "Some names cannot be used by Windows shell operations";

enum Msg {
    Req(ProviderRequest),
    Hello(u64, Result<String, ProtoError>),
    Event(u64, Event),
    Lost(u64, String),
    Answer(ReqId, Option<Resolve>, Option<Resolve>),
    Recover(ReqId, Option<Recover>, bool),
    ConflictAnswers(ReqId, Option<Vec<Resolve>>),
    Quit,
}

struct Conn {
    id: u64,
    input: Box<dyn Write + Send>,
    frame: Vec<u8>,
    stop: Box<dyn FnOnce(Duration) + Send>,
}

impl Conn {
    fn end(self, grace: Duration) {
        drop(self.input);
        (self.stop)(grace);
    }
}

enum State {
    Idle,
    Starting { conn: Conn, deadline: Instant, delivered: bool },
    Ready(Conn),
    Simplified,
}

struct ListState {
    gen: u64,
    path: FsPath,
    view: ViewSpec,
    out: Arc<SnapshotSlot>,
    cancel: GenToken,
    listing: Listing,
    keys: SortKeys,
    start: Instant,
    next_partial: Instant,
}

impl ListState {
    fn publish(&mut self, wake: &Wake) {
        let began = Instant::now();
        if began < self.next_partial || !self.cancel.is_current(self.gen) {
            return;
        }
        let snap = snapshot(self.gen, &self.path, self.listing.clone(), self.keys.clone(), self.view, false, None, self.start.elapsed());
        if self.cancel.is_current(self.gen) {
            self.out.publish(snap);
            wake();
        }
        let done = Instant::now();
        self.next_partial = done + PARTIAL_EVERY.max((done - began) * PARTIAL_COST_FACTOR);
    }

    fn finish(self, error: Option<FsError>, wake: &Wake) {
        if self.cancel.is_current(self.gen) {
            let snap = snapshot(self.gen, &self.path, self.listing, self.keys, self.view, true, error, self.start.elapsed());
            if self.cancel.is_current(self.gen) {
                self.out.publish(snap);
                wake();
            }
        }
    }
}

struct OpState {
    tab: TabId,
    op: OpId,
    request: FileOp,
    ctl: OpCtl,
    cancelled: bool,
    paused: bool,
    copy_limit: u32,
    clear: Option<u64>,
    performed: Option<FileOp>,
    undo: Option<Step>,
    replaced: Vec<(FsPath, Option<FsPath>)>,
}

enum Pending {
    List(Box<ListState>),
    Sizes { tab: TabId, gen: u64, cancel: GenToken, wanted: HashSet<u32> },
    Op(Box<OpState>),
}

struct Ctl {
    distro: String,
    admin: bool,
    launcher: Option<Box<dyn AgentLauncher>>,
    local: Arc<dyn Provider>,
    events: Sender<ProviderEvent>,
    wake: Wake,
    tx: Sender<Msg>,
    timing: Timing,
    clipboard: Clipboard,
    state: State,
    conns: u64,
    next_id: ReqId,
    queue: Vec<ProviderRequest>,
    clears: HashMap<OpId, u64>,
    pending: HashMap<ReqId, Pending>,
    watches: HashMap<TabId, (u64, ReqId)>,
    crashes: VecDeque<Instant>,
    busy_at: Instant,
    working: Arc<AtomicBool>,
}

pub struct WslProvider {
    tx: Sender<Msg>,
    working: Arc<AtomicBool>,
}

impl WslProvider {
    pub fn new(distro: String, launcher: Option<Box<dyn AgentLauncher>>, local: Arc<dyn Provider>, events: Sender<ProviderEvent>, wake: Wake, timing: Timing, clipboard: Clipboard) -> Result<Self, PlatformError> {
        let name = format!("flit-wsl-{distro}");
        Self::spawn(name, distro, false, launcher, local, events, wake, timing, clipboard)
    }

    pub fn admin(launcher: Option<Box<dyn AgentLauncher>>, local: Arc<dyn Provider>, events: Sender<ProviderEvent>, wake: Wake, timing: Timing, clipboard: Clipboard) -> Result<Self, PlatformError> {
        Self::spawn("flit-admin".into(), "root".into(), true, launcher, local, events, wake, timing, clipboard)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn(name: String, distro: String, admin: bool, launcher: Option<Box<dyn AgentLauncher>>, local: Arc<dyn Provider>, events: Sender<ProviderEvent>, wake: Wake, timing: Timing, clipboard: Clipboard) -> Result<Self, PlatformError> {
        let (tx, rx) = unbounded();
        let working = Arc::new(AtomicBool::new(false));
        let present = launcher.is_some() || admin;
        let ctl = Ctl {
            distro,
            admin,
            launcher,
            local,
            events,
            wake,
            tx: tx.clone(),
            timing,
            clipboard,
            state: if present { State::Idle } else { State::Simplified },
            conns: 0,
            next_id: 0,
            queue: Vec::new(),
            clears: HashMap::new(),
            pending: HashMap::new(),
            watches: HashMap::new(),
            crashes: VecDeque::new(),
            busy_at: Instant::now(),
            working: working.clone(),
        };
        std::thread::Builder::new().name(name.clone()).spawn(move || ctl.run(rx)).map_err(|e| PlatformError::new(-1, format!("cannot start {name}: {e}")))?;
        Ok(Self { tx, working })
    }

    pub fn quit(&self) {
        let _ = self.tx.send(Msg::Quit);
    }

    pub fn wait_idle(&self, end: Instant) {
        while self.working.load(Ordering::Acquire) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Provider for WslProvider {
    fn submit(&self, req: ProviderRequest) {
        let _ = self.tx.send(Msg::Req(req));
    }
}

impl Drop for WslProvider {
    fn drop(&mut self) {
        self.quit();
    }
}

fn hello(build: &str) -> Hello {
    Hello { build: build.to_owned(), ..Hello::new(Protocol::Provider, VERSION) }
}

fn linux(op: &FileOp) -> bool {
    op.all_paths(|p| p.kind() == PathKind::Unix && flit_core::archive::split(p).is_none())
}

fn runs(op: &FileOp, admin: bool) -> bool {
    agent_runs(op) || (admin && matches!(op, FileOp::NewFile { .. } | FileOp::Link { .. } | FileOp::Flatten(_)))
}

fn starts_agent(req: &ProviderRequest, admin: bool) -> bool {
    match req {
        ProviderRequest::List { .. } | ProviderRequest::DirSizes { .. } => true,
        ProviderRequest::Op { op, .. } => runs(op, admin) && linux(op),
        _ => false,
    }
}

fn for_agent(req: &ProviderRequest, admin: bool) -> bool {
    let archived = match req {
        ProviderRequest::List { path, .. } | ProviderRequest::DirSizes { dir: path, .. } | ProviderRequest::Watch { path: Some(path), .. } => flit_core::archive::split(path).is_some(),
        _ => false,
    };
    !archived && (starts_agent(req, admin) || matches!(req, ProviderRequest::Watch { .. }))
}

fn windows_form(req: &ProviderRequest) -> bool {
    matches!(req, ProviderRequest::Op { op, .. } if !op.all_paths(|p| p.kind() == PathKind::Unix))
}

fn refusal(e: ProtoError) -> String {
    match e {
        ProtoError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof => S::ErrorsEngineAdminSilent.en().to_owned(),
        ProtoError::Io(e) => e.to_string(),
        other => other.to_string(),
    }
}

fn read_events(id: u64, mut output: Box<dyn Read + Send>, ours: Hello, tx: Sender<Msg>) {
    let theirs = read_hello(&mut output, &ours).map(|h| h.build);
    let ok = theirs.is_ok();
    if tx.send(Msg::Hello(id, theirs)).is_err() || !ok {
        return;
    }
    let mut buf = Vec::new();
    let lost = loop {
        match read_frame::<_, Event>(&mut output, &mut buf) {
            Ok(ev) => match ev.validate(false) {
                Ok(()) => {
                    if tx.send(Msg::Event(id, ev)).is_err() {
                        return;
                    }
                }
                Err(e) => break e.to_string(),
            },
            Err(e) => break e.to_string(),
        }
    };
    let _ = tx.send(Msg::Lost(id, lost));
}

impl Ctl {
    fn run(mut self, rx: Receiver<Msg>) {
        let mut next_poll = Instant::now();
        loop {
            self.working.store(self.operating(), Ordering::Release);
            if matches!(&self.state, State::Starting { deadline, .. } if Instant::now() >= *deadline) {
                self.timer();
            }
            if Instant::now() >= next_poll && self.needs_poll() {
                self.poll_cancels();
                next_poll = Instant::now() + CANCEL_POLL;
            }
            let msg = match self.deadline(next_poll) {
                Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match msg {
                Ok(Msg::Req(req)) => self.request(req),
                Ok(Msg::Hello(id, theirs)) => self.hello(id, theirs),
                Ok(Msg::Event(id, ev)) => {
                    if matches!(&self.state, State::Ready(c) if c.id == id) {
                        self.busy_at = Instant::now();
                        self.event(ev);
                    }
                }
                Ok(Msg::Lost(id, why)) => {
                    if matches!(&self.state, State::Ready(c) if c.id == id) {
                        self.crashed(&why);
                    }
                }
                Ok(Msg::Answer(id, choice, policy)) => {
                    if matches!(self.pending.get(&id), Some(Pending::Op(_))) {
                        self.send(Request::Answer { id, choice, policy });
                    }
                }
                Ok(Msg::ConflictAnswers(id, choices)) => {
                    if matches!(self.pending.get(&id), Some(Pending::Op(_))) {
                        self.send(Request::ConflictAnswers { id, choices });
                    }
                }
                Ok(Msg::Recover(id, choice, all)) => {
                    if matches!(self.pending.get(&id), Some(Pending::Op(_))) {
                        self.send(Request::Recover { id, choice, all });
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.timer(),
                Ok(Msg::Quit) | Err(RecvTimeoutError::Disconnected) => return self.quit(),
            }
        }
    }

    fn operating(&self) -> bool {
        self.pending.values().any(|pending| matches!(pending, Pending::Op(_)))
    }

    fn quit(self) {
        for pending in self.pending.values() {
            if let Pending::Op(op) = pending {
                op.ctl.cancel();
            }
        }
        let grace = if self.operating() { OPS_GRACE } else { Duration::ZERO };
        if let State::Starting { conn, .. } | State::Ready(conn) = self.state {
            conn.end(grace);
        }
        self.working.store(false, Ordering::Release);
    }

    fn idle(&self) -> bool {
        self.watches.is_empty() && self.pending.is_empty()
    }

    fn needs_poll(&self) -> bool {
        self.pending.values().any(|p| !matches!(p, Pending::Op(o) if o.cancelled))
    }

    fn deadline(&self, next_poll: Instant) -> Option<Instant> {
        match &self.state {
            State::Starting { deadline, .. } => Some(*deadline),
            State::Ready(_) if self.idle() => Some(self.busy_at + self.timing.idle),
            State::Ready(_) if self.needs_poll() => Some(next_poll),
            _ => None,
        }
    }

    fn poll_cancels(&mut self) {
        let mut newly = Vec::new();
        self.pending.retain(|&id, pending| {
            let op = match pending {
                Pending::List(list) if list.cancel.is_current(list.gen) => return true,
                Pending::Sizes { gen, cancel, .. } if cancel.is_current(*gen) => return true,
                Pending::List(_) | Pending::Sizes { .. } => {
                    newly.push(Request::Cancel { id });
                    return false;
                }
                Pending::Op(op) => op,
            };
            if op.cancelled {
                return true;
            }
            if op.ctl.is_cancelled() {
                op.cancelled = true;
                newly.push(Request::Cancel { id });
                return true;
            }
            let paused = op.ctl.is_paused();
            if op.paused != paused {
                op.paused = paused;
                newly.push(Request::Pause { id, paused });
            }
            let megabytes_per_second = op.ctl.copy_limit();
            if op.copy_limit != megabytes_per_second {
                op.copy_limit = megabytes_per_second;
                newly.push(Request::CopyLimit { id, megabytes_per_second });
            }
            true
        });
        for req in newly {
            self.send(req);
        }
    }

    fn timer(&mut self) {
        let now = Instant::now();
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Starting { conn, deadline, .. } if now >= deadline => {
                tracing::warn!("agent for {} sent no greeting in {:?}", self.distro, self.timing.hello);
                conn.end(Duration::ZERO);
                if self.admin {
                    self.refuse(S::ErrorsEngineAdminSilent.en());
                } else {
                    self.simplify();
                }
            }
            State::Ready(mut conn) if self.idle() && now >= self.busy_at + self.timing.idle => {
                tracing::info!("stopping the idle WSL agent for {}", self.distro);
                let _ = write_frame(&mut conn.input, &Request::Shutdown).and_then(|()| conn.input.flush().map_err(ProtoError::Io));
                conn.end(self.timing.stop_grace);
            }
            other => self.state = other,
        }
    }

    fn emit(&self, ev: ProviderEvent) {
        let _ = self.events.send(ev);
        (self.wake)();
    }

    fn fallback(&self, req: ProviderRequest) {
        if let ProviderRequest::Op { tab, id, ctl, .. } = &req {
            if ctl.replay().is_some() {
                return self.emit(ProviderEvent::OpDone { tab: *tab, id: *id, error: Some(S::ErrorsOpsUndoUnavailable.en().into()), report: None });
            }
        }
        if self.admin {
            return match req {
                ProviderRequest::Op { tab, id, .. } => self.emit(ProviderEvent::OpDone { tab, id, error: Some(S::ErrorsEngineAdminUnavailable.en().into()), report: None }),
                req => self.local.submit(req),
            };
        }
        let op = match &req {
            ProviderRequest::Op { tab, id, .. } => Some((*tab, *id)),
            _ => None,
        };
        match (via_unc(&self.distro, req), op) {
            (Some(req), _) => self.local.submit(req),
            (None, Some((tab, id))) => self.emit(ProviderEvent::OpDone { tab, id, error: Some(flit_core::i18n::S::ErrorsEngineUnmappable.en().into()), report: None }),
            (None, None) => tracing::warn!("path is not reachable through \\\\wsl.localhost\\{}", self.distro),
        }
    }

    fn note(&self, req: &ProviderRequest) {
        if let ProviderRequest::List { tab, gen, .. } = req {
            let text = if self.admin { S::ErrorsEngineAdminWaiting.en().to_owned() } else { format!("Starting {}…", self.distro) };
            self.emit(ProviderEvent::Status { tab: *tab, gen: *gen, text });
        }
    }

    fn paste(&mut self, tab: TabId, id: OpId, dest: FsPath, ctl: OpCtl) -> Option<ProviderRequest> {
        let (items, cut) = match (self.clipboard.files)() {
            Ok(files) => files,
            Err(e) => {
                self.emit(ProviderEvent::OpDone { tab, id, error: Some(OpError::new(e.kind, e.message)), report: None });
                return None;
            }
        };
        let inside: Option<Vec<FsPath>> = items
            .into_iter()
            .map(|p| match Location::from_local(p) {
                Location::Wsl { distro, path } if !self.admin && distro.eq_ignore_ascii_case(&self.distro) && flit_core::archive::split(&path).is_none() => Some(path),
                Location::Local(path) if self.admin && path.kind() == PathKind::Unix && flit_core::archive::split(&path).is_none() => Some(path),
                _ => None,
            })
            .collect();
        let Some(items) = inside else {
            self.fallback(ProviderRequest::Op { tab, id, op: FileOp::Paste { dest }, ctl });
            return None;
        };
        let op = if let Some(cut) = cut {
            self.clears.insert(id, cut);
            FileOp::Move { items: items.into_iter().filter(|i| i.parent().as_ref() != Some(&dest)).collect(), dest }
        } else {
            FileOp::Copy { items, dest }
        };
        Some(ProviderRequest::Op { tab, id, op, ctl })
    }

    fn request(&mut self, req: ProviderRequest) {
        if windows_form(&req) {
            return self.local.submit(req);
        }
        let req = match req {
            ProviderRequest::Op { tab, id, op: FileOp::Paste { dest }, ctl } if !matches!(self.state, State::Simplified) => match self.paste(tab, id, dest, ctl) {
                Some(req) => req,
                None => return,
            },
            req => req,
        };
        if matches!(self.state, State::Simplified) || !for_agent(&req, self.admin) {
            return self.fallback(req);
        }
        if matches!(self.state, State::Ready(_)) {
            return self.dispatch(req);
        }
        if let ProviderRequest::Watch { tab, path: None, .. } = req {
            return self.queue.retain(|q| !matches!(q, ProviderRequest::Watch { tab: t, .. } if *t == tab));
        }
        let start = matches!(self.state, State::Idle) && starts_agent(&req, self.admin);
        if !start && matches!(self.state, State::Starting { .. }) {
            self.note(&req);
        }
        self.queue.push(req);
        if start {
            self.queue.iter().for_each(|r| self.note(r));
            self.start(false);
        }
    }

    fn build(&self) -> &str {
        self.launcher.as_ref().map_or("", |l| l.build())
    }

    fn start(&mut self, delivered: bool) {
        let Some(launcher) = &self.launcher else { return self.simplify() };
        let process = match launcher.launch() {
            Ok(p) => p,
            Err(e) if self.admin => return self.refuse(&e.to_string()),
            Err(e) => {
                tracing::warn!("cannot start the WSL agent for {}: {e}", self.distro);
                return self.simplify();
            }
        };
        self.conns += 1;
        let ours = hello(self.build());
        let mut input = process.input;
        let _ = write_frame(&mut input, &ours).and_then(|()| input.flush().map_err(ProtoError::Io));
        let (id, tx, output) = (self.conns, self.tx.clone(), process.output);
        let reader = std::thread::Builder::new().name(format!("flit-wsl-read-{}", self.distro)).spawn(move || read_events(id, output, ours, tx));
        let conn = Conn { id, input, frame: Vec::new(), stop: process.stop };
        if let Err(e) = reader {
            tracing::warn!("cannot read from the WSL agent for {}: {e}", self.distro);
            conn.end(Duration::ZERO);
            return self.simplify();
        }
        self.state = State::Starting { conn, deadline: Instant::now() + self.timing.hello, delivered };
    }

    fn hello(&mut self, id: u64, theirs: Result<String, ProtoError>) {
        if !matches!(&self.state, State::Starting { conn, .. } if conn.id == id) {
            return;
        }
        let State::Starting { conn, delivered, .. } = std::mem::replace(&mut self.state, State::Idle) else { unreachable!() };
        let why = match theirs {
            Ok(build) if build == self.build() => {
                self.state = State::Ready(conn);
                self.busy_at = Instant::now();
                tracing::info!("WSL agent {build} is ready in {}", self.distro);
                return std::mem::take(&mut self.queue).into_iter().for_each(|r| self.request(r));
            }
            Ok(build) => format!("it is build {build:?}"),
            Err(e) if self.admin => {
                conn.end(Duration::ZERO);
                return self.refuse(&refusal(e));
            }
            Err(e) => e.to_string(),
        };
        conn.end(Duration::ZERO);
        if self.admin {
            tracing::warn!("administrator agent answered with another build ({why})");
            return self.refuse(S::ErrorsEngineAdminProgram.en());
        }
        if delivered {
            tracing::warn!("WSL agent for {} still fails after delivery ({why})", self.distro);
            return self.simplify();
        }
        tracing::info!("delivering the WSL agent to {} ({why})", self.distro);
        match self.launcher.as_ref().map_or_else(|| Err(io::Error::other("no agent")), |l| l.deliver()) {
            Ok(()) => self.start(true),
            Err(e) => {
                tracing::warn!("cannot deliver the WSL agent to {}: {e}", self.distro);
                self.simplify();
            }
        }
    }

    fn refuse(&mut self, why: &str) {
        tracing::warn!("cannot start the administrator agent: {why}");
        self.state = State::Idle;
        let error = flit_core::tr_en!(S::ErrorsEngineAdminDenied, why = why);
        let mut told = HashSet::new();
        for req in std::mem::take(&mut self.queue) {
            match req {
                ProviderRequest::List { tab, gen, path, view, case, out, cancel } => {
                    let now = Instant::now();
                    let list = ListState { gen, path, view, out, cancel, listing: Listing::default(), keys: SortKeys::new(case), start: now, next_partial: now };
                    list.finish(Some(FsError { kind: FsErrorKind::Unavailable, code: 0 }), &self.wake);
                    if told.insert(tab) {
                        self.emit(ProviderEvent::Denied { tab, error: error.clone() });
                    }
                }
                ProviderRequest::Op { tab, id, .. } => self.emit(ProviderEvent::OpDone { tab, id, error: Some(error.clone().into()), report: None }),
                ProviderRequest::DirSizes { tab, gen, items, .. } => self.emit(ProviderEvent::SizesSkipped { tab, gen, items: items.iter().map(|(i, _)| *i).collect() }),
                _ => {}
            }
        }
    }

    fn simplify(&mut self) {
        if self.admin {
            return self.refuse(S::ErrorsEngineAdminSilent.en());
        }
        tracing::warn!("{} uses \\\\wsl.localhost until Flit restarts", self.distro);
        self.state = State::Simplified;
        std::mem::take(&mut self.queue).into_iter().for_each(|r| self.fallback(r));
    }

    fn write(&mut self, req: &Request) -> Result<(), ProtoError> {
        let State::Ready(conn) = &mut self.state else { return Ok(()) };
        write_frame_buffered(&mut conn.input, req, &mut conn.frame)?;
        Ok(conn.input.flush()?)
    }

    fn send(&mut self, req: Request) {
        if let Err(e) = self.write(&req) {
            self.crashed(&e.to_string());
        }
    }

    fn id(&mut self) -> ReqId {
        self.next_id += 1;
        self.next_id
    }

    fn dispatch(&mut self, req: ProviderRequest) {
        self.busy_at = Instant::now();
        match req {
            ProviderRequest::List { gen, path, view, case, out, cancel, .. } => {
                if !cancel.is_current(gen) {
                    return;
                }
                let id = self.id();
                let now = Instant::now();
                let list = ListState { gen, path: path.clone(), view, out, cancel, listing: Listing::default(), keys: SortKeys::new(case), start: now, next_partial: now };
                self.pending.insert(id, Pending::List(Box::new(list)));
                self.send(Request::List { id, path });
            }
            ProviderRequest::Watch { tab, gen, path: Some(path) } => {
                let id = self.id();
                if let Some((_, old)) = self.watches.insert(tab, (gen, id)) {
                    self.send(Request::Cancel { id: old });
                }
                self.send(Request::Watch { id, path });
            }
            ProviderRequest::Watch { tab, path: None, .. } => {
                if let Some((_, old)) = self.watches.remove(&tab) {
                    self.send(Request::Cancel { id: old });
                }
            }
            ProviderRequest::DirSizes { tab, gen, dir, items, cancel, allowed } => {
                if !cancel.is_current(gen) || items.is_empty() {
                    return;
                }
                if !allowed[0] {
                    self.emit(ProviderEvent::SizesSkipped { tab, gen, items: items.iter().map(|(i, _)| *i).collect() });
                    return;
                }
                let id = self.id();
                self.pending.insert(id, Pending::Sizes { tab, gen, cancel, wanted: items.iter().map(|(i, _)| *i).collect() });
                self.send(Request::DirSizes { id, dir, items });
            }
            ProviderRequest::Op { tab, id: op, op: request, ctl } if runs(&request, self.admin) => {
                let clear = self.clears.remove(&op);
                if ctl.is_cancelled() {
                    return self.emit(ProviderEvent::OpDone { tab, id: op, error: Some(OpError::new(crate::PlatformErrorKind::Cancelled, CANCELLED)), report: Some(OpReport::new(request, Vec::new())) });
                }
                let id = self.id();
                ctl.set_copy_limit_available(ctl.replay().is_none() && request.is_copy_or_move());
                let message = match ctl.replay() {
                    Some(plan) => Request::Replay { id, plan: plan.clone() },
                    None => Request::Op { id, op: request.clone(), policy: ctl.policy() },
                };
                self.pending.insert(id, Pending::Op(Box::new(OpState { tab, op, request, ctl, cancelled: false, paused: false, copy_limit: 0, clear, performed: None, undo: None, replaced: Vec::new() })));
                self.send(Request::Lang { code: flit_core::i18n::lang().code().into() });
                match self.write(&message) {
                    Ok(()) => {}
                    Err(ProtoError::TooLarge(_)) => {
                        self.pending.remove(&id);
                        self.emit(ProviderEvent::OpDone { tab, id: op, error: Some(S::ErrorsOpsTooManyItems.en().into()), report: None });
                    }
                    Err(e) => self.crashed(&e.to_string()),
                }
            }
            other => self.fallback(other),
        }
    }

    fn cancel(&mut self, id: ReqId) {
        self.pending.remove(&id);
        self.send(Request::Cancel { id });
    }

    fn watcher(&self, id: ReqId) -> Option<(TabId, u64)> {
        self.watches.iter().find(|(_, (_, w))| *w == id).map(|(&tab, &(gen, _))| (tab, gen))
    }

    fn ask(&mut self, id: ReqId, conflict: flit_core::provider::Conflict) {
        let Some(Pending::Op(o)) = self.pending.get(&id) else { return };
        if let Err(e) = check_conflict(&o.request, &conflict) {
            return self.crashed(&e.to_string());
        }
        let (tab, op, ctl, events, wake, tx) = (o.tab, o.op, o.ctl.clone(), self.events.clone(), self.wake.clone(), self.tx.clone());
        let asked = std::thread::Builder::new().name(format!("flit-wsl-ask-{op}")).spawn(move || {
            let choice = ctl.resolve(&conflict, || {
                let _ = events.send(ProviderEvent::OpConflict { tab, id: op, conflict: conflict.clone() });
                wake();
            });
            let _ = tx.send(Msg::Answer(id, choice, ctl.policy()));
        });
        if asked.is_err() {
            self.send(Request::Answer { id, choice: None, policy: None });
        }
    }

    fn review_conflicts(&mut self, id: ReqId, conflicts: Vec<flit_core::provider::Conflict>) {
        let Some(Pending::Op(o)) = self.pending.get(&id) else { return };
        if let Err(e) = check_conflicts(&o.request, &conflicts) {
            return self.crashed(&e.to_string());
        }
        let (tab, op, ctl, events, wake, tx) = (o.tab, o.op, o.ctl.clone(), self.events.clone(), self.wake.clone(), self.tx.clone());
        let started = std::thread::Builder::new().name(format!("flit-wsl-review-{op}")).spawn(move || {
            let choices = ctl.confirm_conflicts(conflicts, |conflicts| {
                if events.send(ProviderEvent::OpConflicts { tab, id: op, conflicts }).is_ok() {
                    wake();
                } else {
                    ctl.cancel();
                }
            });
            let _ = tx.send(Msg::ConflictAnswers(id, choices));
        });
        if started.is_err() {
            self.send(Request::ConflictAnswers { id, choices: None });
        }
    }

    fn recover(&mut self, id: ReqId, failure: Failure) {
        let Some(Pending::Op(o)) = self.pending.get(&id) else { return };
        let valid = if let Some(plan) = o.ctl.replay() { plan.steps.iter().any(|op| check_failure(op, &failure).is_ok()) } else { check_failure(&o.request, &failure).is_ok() };
        if !valid {
            return self.crashed("a failure path lies outside the operation");
        }
        let (tab, op, ctl, events, wake, tx) = (o.tab, o.op, o.ctl.clone(), self.events.clone(), self.wake.clone(), self.tx.clone());
        let asked = std::thread::Builder::new().name(format!("flit-wsl-fail-{op}")).spawn(move || {
            let choice = ctl.recover(failure.fatal, || {
                let _ = events.send(ProviderEvent::OpFailure { tab, id: op, failure });
                wake();
            });
            let _ = tx.send(Msg::Recover(id, choice, ctl.skips_failures()));
        });
        if asked.is_err() {
            self.send(Request::Recover { id, choice: None, all: false });
        }
    }

    fn finished(&mut self, id: ReqId, error: Option<OpError>, items: Vec<(FsPath, FsPath)>) {
        let Some(Pending::Op(o)) = self.pending.remove(&id) else { return };
        let valid = if let Some(plan) = o.ctl.replay() { replay_report_fits(&plan.steps, &items) } else { check_report(&o.request, &items).is_ok() };
        if !valid {
            self.emit(ProviderEvent::OpDone { tab: o.tab, id: o.op, error: Some(self.lost().into()), report: None });
            return self.crashed("a reported path lies outside the operation");
        }
        if let Some(cut) = o.clear.filter(|_| error.is_none()) {
            (self.clipboard.clear)(cut);
        }
        let mut report = OpReport::new(o.performed.unwrap_or(o.request), items);
        report.undo.replaced = o.replaced;
        report.undo.checked = o.undo.or_else(|| undo::inverse(&report).map(|_| Step::Refuse(S::ErrorsOpsUndoUnavailable.en())));
        if !report.items.is_empty() && matches!(report.undo.checked, Some(Step::Checked(_))) && o.ctl.replay().is_none() {
            let expected = undo::inverse_ops(&report)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|step| match step {
                    Step::Run(FileOp::Delete(paths)) => Some(FileOp::Trash(paths)),
                    Step::Run(op) => Some(op),
                    _ => None,
                })
                .collect::<Vec<_>>();
            if !matches!(&report.undo.checked, Some(Step::Checked(plan)) if plan.steps == expected) {
                report.undo.checked = Some(Step::Refuse(S::ErrorsOpsUndoUnavailable.en()));
            }
        }
        if let (Some(previous), Some(Step::Checked(next))) = (o.ctl.replay(), &report.undo.checked) {
            let known: HashSet<_> = previous.checks.iter().map(|(path, _)| path).chain(report.items.iter().flat_map(|(from, to)| [from, to])).collect();
            if !next.checks.iter().all(|(path, _)| known.contains(path)) {
                report.undo.checked = Some(Step::Refuse(S::ErrorsOpsUndoUnavailable.en()));
            }
        }
        self.emit(ProviderEvent::OpDone { tab: o.tab, id: o.op, error, report: Some(report) });
    }

    fn performed(&mut self, id: ReqId, op: FileOp) {
        let Some(Pending::Op(o)) = self.pending.get_mut(&id) else { return };
        if o.ctl.replay().is_some() {
            return;
        }
        match check_performed(&o.request, &op) {
            Ok(()) => o.performed = Some(op),
            Err(e) => self.crashed(&e.to_string()),
        }
    }

    fn event(&mut self, ev: Event) {
        match ev {
            Event::Entries { id, batch } => {
                let Some(Pending::List(l)) = self.pending.get_mut(&id) else { return };
                if !l.cancel.is_current(l.gen) {
                    return self.cancel(id);
                }
                let first = l.listing.len();
                if let Err(e) = batch.append_to(&mut l.listing, false) {
                    return self.crashed(&e.to_string());
                }
                for i in first..l.listing.len() {
                    l.keys.push(l.listing.name(i as u32));
                }
                l.publish(&self.wake);
            }
            Event::ListDone { id, error } => {
                if let Some(Pending::List(l)) = self.pending.remove(&id) {
                    l.finish(error.map(FsError::from_linux), &self.wake);
                }
            }
            Event::Changes { id, changes } => {
                if let Some((tab, gen)) = self.watcher(id) {
                    self.emit(ProviderEvent::Changes { tab, gen, changes });
                }
            }
            Event::Rescan { id } => {
                if let Some((tab, gen)) = self.watcher(id) {
                    self.emit(ProviderEvent::Rescan { tab, gen });
                }
            }
            Event::DirSize { id, idx, stats } => {
                let Some(Pending::Sizes { tab, gen, cancel, wanted }) = self.pending.get_mut(&id) else { return };
                if !cancel.is_current(*gen) {
                    return self.cancel(id);
                }
                let (tab, gen, fresh) = (*tab, *gen, wanted.remove(&idx));
                if wanted.is_empty() {
                    self.pending.remove(&id);
                }
                if fresh {
                    self.emit(ProviderEvent::DirSize { tab, gen, idx, stats });
                }
            }
            Event::OpProgress { id, progress } => {
                if let Some(Pending::Op(o)) = self.pending.get(&id) {
                    self.emit(ProviderEvent::OpProgress { tab: o.tab, id: o.op, progress });
                }
            }
            Event::OpConflict { id, conflict } => self.ask(id, conflict),
            Event::OpConflicts { id, conflicts } => self.review_conflicts(id, conflicts),
            Event::OpFailure { id, failure } => self.recover(id, failure),
            Event::OpDone { id, error, items } => self.finished(id, error, items),
            Event::OpPerformed { id, op } => self.performed(id, op),
            Event::OpReplaced { id, targets } => {
                if let Some(Pending::Op(o)) = self.pending.get_mut(&id).filter(|p| matches!(p, Pending::Op(o) if o.ctl.replay().is_none())) {
                    if let Err(e) = check_replacements(&o.request, &targets) {
                        return self.crashed(&e.to_string());
                    }
                    o.replaced.extend(targets);
                }
            }
            Event::OpUndo { id, undo } => {
                if let Some(Pending::Op(o)) = self.pending.get_mut(&id) {
                    o.undo = Some(match undo {
                        Undo::Checked(plan) => Step::Checked(plan),
                        Undo::Unavailable => Step::Refuse(S::ErrorsOpsUndoUnavailable.en()),
                        Undo::BackupUnavailable => Step::Refuse(S::ErrorsOpsUndoBackup.en()),
                        Undo::NotRecycled => Step::Refuse(S::ErrorsOpsNotRecycled.en()),
                        Undo::StampUnavailable => Step::Refuse(S::ErrorsOpsUndoStamp.en()),
                    });
                }
            }
            Event::Stat { .. } => {}
        }
    }

    fn lost(&self) -> String {
        if self.admin {
            S::ErrorsEngineAdminLost.en().to_owned()
        } else {
            flit_core::tr_en!(S::ErrorsEngineWslLost, distro = self.distro)
        }
    }

    fn stopped(&self) -> String {
        if self.admin {
            S::ErrorsEngineAdminStopped.en().to_owned()
        } else {
            flit_core::tr_en!(S::ErrorsEngineWslStopped, distro = self.distro)
        }
    }

    fn crashed(&mut self, why: &str) {
        tracing::warn!("WSL agent for {} stopped: {why}", self.distro);
        if let State::Ready(conn) = std::mem::replace(&mut self.state, State::Idle) {
            conn.end(Duration::ZERO);
        }
        let lost = self.lost();
        for (_, p) in std::mem::take(&mut self.pending) {
            match p {
                Pending::List(l) => l.finish(Some(FsError { kind: FsErrorKind::Unavailable, code: 0 }), &self.wake),
                Pending::Op(o) => {
                    o.ctl.close_conflict_review();
                    o.ctl.answer(Resolve::Skip, false);
                    o.ctl.answer_failure(Recover::Skip, false);
                    self.emit(ProviderEvent::OpDone { tab: o.tab, id: o.op, error: Some(lost.clone().into()), report: None });
                }
                Pending::Sizes { tab, gen, wanted, .. } => self.emit(ProviderEvent::SizesSkipped { tab, gen, items: wanted.into_iter().collect() }),
            }
        }
        self.clears.clear();
        for (tab, _) in std::mem::take(&mut self.watches) {
            self.emit(ProviderEvent::OpDone { tab, id: 0, error: Some(self.stopped().into()), report: None });
        }
        let now = Instant::now();
        self.crashes.push_back(now);
        while self.crashes.front().is_some_and(|&t| now.duration_since(t) > self.timing.crash_window) {
            self.crashes.pop_front();
        }
        if !self.admin && self.crashes.len() >= self.timing.max_crashes {
            self.simplify();
        }
    }
}

#[cfg(test)]
#[path = "../test/wsl.rs"]
mod tests;
