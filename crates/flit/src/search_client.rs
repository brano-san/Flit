use crate::find::{self, Found, Hit};
use crate::space_map::Extensions;
use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use flit_core::i18n::S;
use flit_core::path::PathKind;
use flit_core::provider::OpCtl;
use flit_core::tags::TagCell;
use flit_core::tr;
use flit_core::ui::space_map::{Batch, DIR};
use flit_core::ui::{IndexState, IndexVolume, SearchBackend, SearchEvent, SearchKey, SearchRequest, SearchRow, SearchScope, SearchSort, SearchSource};
use flit_core::{FsPath, Location};
use flit_platform::{start_indexer, Duplex, FilePlatform, IndexSource, PlatformError, ProfilePlatform, SearchPlatform, Service, Wake, WindowId};
use flit_proto::listing::EntryBatch;
use flit_proto::transport::{handshake, read_frame_limited, write_frame_buffered, Hello, Protocol, MAX_FRAME};
use flit_proto::ProtoError;
use flit_search::engine::MAX_ROWS;
use flit_search::index::lowercase;
use flit_search::proto::{Message, Sort, SortKey, VolumeInfo, VolumeState, VERSION, WITHOUT_CLOSE};
use flit_search::query::{self, Clock, Query};
use flit_search::session::{Session, SharedIndex, FIRST_PAGE};
use flit_search::sizes::MAX_ENTRIES;
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(250);
const LIVE_TICK: Duration = Duration::from_millis(100);
const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
const IDLE_POLL: Duration = Duration::from_millis(500);
const FRAME_TIMEOUT: Duration = Duration::from_secs(10);
const SERVICE_RETRY: Duration = Duration::from_secs(60);
const CLUSTER: u64 = 4096;
const INDEX_IDLE: Duration = Duration::from_secs(30 * 60);

type Conn<P> = <<P as SearchPlatform>::Service as Service>::Conn;
type Connect<P> = Box<dyn Fn() -> Result<Conn<P>, PlatformError> + Send>;
type Fallback<P> = Box<dyn Fn() -> Result<(<P as SearchPlatform>::FallbackIndex, Option<PathBuf>), PlatformError> + Send>;
type Out = Sender<(WindowId, SearchEvent)>;

#[derive(Default)]
struct WindowSearch {
    generation: AtomicU64,
    facets: Arc<AtomicU64>,
}

enum Cmd {
    Shutdown,
    Indexing(bool),
    Req(WindowId, Arc<WindowSearch>, SearchRequest),
    Lost(WindowId, String),
    Forget(WindowId),
    Sizes(WindowId, u64, FsPath, OpCtl),
    Finished(WindowId, u64),
    Metadata { portable: bool, tags: bool },
}

pub struct SearchClient {
    tx: Sender<Cmd>,
    latest: HashMap<WindowId, Arc<WindowSearch>>,
    pub events: Receiver<(WindowId, SearchEvent)>,
    portable: bool,
    tags_enabled: bool,
}

impl SearchClient {
    pub fn start<P: SearchPlatform + FilePlatform + ProfilePlatform + 'static>(wake: Wake, utc_offset: fn() -> i32, tags: TagCell) -> Result<Self, PlatformError> {
        let (tx, rx) = unbounded();
        let (out, events) = unbounded();
        let mut worker = Worker::<P>::new(rx, tx.clone(), out, wake, utc_offset, tags);
        std::thread::Builder::new().name("flit-search".into()).spawn(move || worker.run()).map_err(|e| PlatformError::new(-1, format!("cannot start flit-search: {e}")))?;
        Ok(Self { tx, latest: HashMap::new(), events, portable: false, tags_enabled: true })
    }

    pub fn configure_indexing(&self, values: &[flit_core::ui::Value]) {
        if let Some(on) = crate::settings::flag(values, "advanced.indexing") {
            self.set_indexing(on);
        }
    }

    pub fn set_indexing(&self, on: bool) {
        let _ = self.tx.send(Cmd::Indexing(on));
    }

    pub fn enable_metadata(&mut self, portable: bool, tags: bool) {
        if (self.portable, self.tags_enabled) != (portable, tags) {
            self.portable = portable;
            self.tags_enabled = tags;
            let _ = self.tx.send(Cmd::Metadata { portable, tags });
        }
    }

    pub fn submit(&mut self, window: WindowId, req: SearchRequest) {
        let latest = self.latest.entry(window).or_default().clone();
        if let SearchRequest::Query { gen, .. } = &req {
            latest.generation.store(*gen, Ordering::Release);
        }
        if req == SearchRequest::Close {
            latest.generation.store(0, Ordering::Release);
            latest.facets.store(0, Ordering::Release);
        }
        if let SearchRequest::Facets { gen, open } = &req {
            latest.facets.store(if *open { *gen } else { 0 }, Ordering::Release);
        }
        let _ = self.tx.send(Cmd::Req(window, latest, req));
    }

    pub fn sizes(&self, window: WindowId, id: u64, path: FsPath, ctl: OpCtl) {
        let _ = self.tx.send(Cmd::Sizes(window, id, path, ctl));
    }

    pub fn forget(&mut self, window: WindowId) {
        if let Some(latest) = self.latest.remove(&window) {
            latest.generation.store(0, Ordering::Release);
            latest.facets.store(0, Ordering::Release);
        }
        let _ = self.tx.send(Cmd::Forget(window));
    }
}

impl Drop for SearchClient {
    fn drop(&mut self) {
        for latest in self.latest.values() {
            latest.generation.store(0, Ordering::Release);
        }
        let _ = self.tx.send(Cmd::Shutdown);
    }
}

pub fn to_message(req: &SearchRequest) -> Option<Message> {
    Some(match req {
        SearchRequest::Query { gen, text, conditions, sort, scope, paths } => {
            let key = match sort.key {
                SearchKey::Name => SortKey::Name,
                SearchKey::Folder => SortKey::Path,
                SearchKey::Size => SortKey::Size,
                SearchKey::Modified => SortKey::Modified,
            };
            let mut paths = paths.clone();
            if let SearchScope::Indexed(folder) = scope {
                paths.under = folder.to_windows();
            }
            Message::Query { gen: *gen, text: text.clone(), conditions: conditions.clone(), sort: Sort { key, descending: sort.descending }, paths }
        }
        SearchRequest::Rows { gen, from, to } => Message::GetRows { gen: *gen, from: *from, to: *to },
        SearchRequest::Folders { gen } => Message::GetFolders { gen: *gen },
        SearchRequest::Facets { gen, open } => Message::GetFacets { gen: *gen, open: *open },
        SearchRequest::Close => Message::Close,
        SearchRequest::Indexing(_) => return None,
    })
}

fn volume(v: VolumeInfo) -> IndexVolume {
    let state = match v.state {
        VolumeState::Scanning { progress } => IndexState::Scanning(progress),
        VolumeState::Ready => IndexState::Ready,
        VolumeState::Unsupported => IndexState::Error("not supported".into()),
        VolumeState::Error(e) => IndexState::Error(e),
    };
    IndexVolume { id: v.id, files: v.files, state }
}

pub fn to_event(msg: Message, backend: SearchBackend, note: &Option<String>) -> Option<SearchEvent> {
    Some(match msg {
        Message::QueryDone { gen, total, .. } if total > i64::MAX as u64 => SearchEvent::QueryError { gen, message: tr!(S::SearchErrorInvalidRows, error = total) },
        Message::QueryDone { gen, total, version } => SearchEvent::Done { gen, total, version },
        Message::Groups { gen, starts } => SearchEvent::Groups { gen, starts },
        Message::Folders { gen, counts } => SearchEvent::Folders { gen, counts },
        Message::Facets { gen, counts } => SearchEvent::Facets { gen, counts },
        Message::Rows { gen, from, entries, dirs } => {
            let windows_names = cfg!(windows) || dirs.iter().any(|dir| !dir.starts_with(b"/"));
            let rows = match entries.entries(windows_names) {
                Ok(it) if dirs.len() == entries.len() => it.zip(dirs).map(|((name, meta), dir)| SearchRow { name: name.to_vec(), dir, meta }).collect(),
                Ok(_) => return Some(SearchEvent::QueryError { gen, message: S::SearchErrorRowsWithoutFolders.t().into() }),
                Err(e) => return Some(SearchEvent::QueryError { gen, message: tr!(S::SearchErrorInvalidRows, error = e) }),
            };
            SearchEvent::Rows { gen, from, rows }
        }
        Message::IndexStatus { volumes } => SearchEvent::Status { backend, volumes: volumes.into_iter().map(volume).collect(), note: note.clone() },
        Message::Error { gen, message } => SearchEvent::QueryError { gen, message },
        Message::Query { .. } | Message::GetRows { .. } | Message::GetFolders { .. } | Message::GetFacets { .. } | Message::Close => return None,
        Message::GetSizes { .. } | Message::Sizes { .. } | Message::SizesDone { .. } => return None,
    })
}

#[derive(Default)]
struct Sizes {
    batch: Batch,
    extensions: Extensions,
    folders: Vec<bool>,
}

impl Sizes {
    fn add(&mut self, entries: &EntryBatch, parents: &[u32], windows_names: bool) -> bool {
        if self.folders.is_empty() {
            self.folders.push(true);
        }
        let Ok(rows) = entries.entries(windows_names) else { return false };
        if entries.len() != parents.len() || self.folders.len() + parents.len() > MAX_ENTRIES {
            return false;
        }
        for ((name, meta), &parent) in rows.zip(parents) {
            if self.folders.get(parent as usize) != Some(&true) {
                return false;
            }
            let folder = meta.attrs & flit_core::listing::attr::DIR != 0;
            let kind = if folder { DIR } else { self.extensions.kind(name, &mut self.batch.kinds) };
            self.batch.push(parent, name, kind, meta.size, meta.size.checked_next_multiple_of(CLUSTER).unwrap_or(meta.size));
            self.folders.push(folder);
        }
        true
    }
}

fn indexed_sizes(index: &SharedIndex, path: &FsPath, ctl: &OpCtl) -> Option<Batch> {
    let mut sizes = Sizes::default();
    let mut sound = true;
    let found = flit_search::sizes::sizes(index, path, None, &|| ctl.is_cancelled(), &mut |m| {
        if let Message::Sizes { entries, parents } = m {
            sound = sound && sizes.add(&entries, &parents, path.sep() == b'\\');
        }
    });
    (found && sound).then_some(sizes.batch)
}

fn remote_sizes<C: Duplex>(mut conn: C, path: FsPath, ctl: &OpCtl) -> Option<Batch> {
    let windows_names = path.sep() == b'\\';
    write_frame_buffered(&mut conn, &Message::GetSizes { path }, &mut Vec::new()).ok()?;
    conn.set_read_timeout(Some(FRAME_TIMEOUT));
    let mut sizes = Sizes::default();
    let mut buf = Vec::new();
    while !ctl.is_cancelled() {
        match read_frame_limited::<_, Message>(&mut conn, &mut buf, MAX_FRAME).ok()? {
            Message::Sizes { entries, parents } if sizes.add(&entries, &parents, windows_names) => {}
            Message::Sizes { .. } => return None,
            Message::SizesDone { found } => return found.then_some(sizes.batch),
            _ => {}
        }
    }
    None
}

enum Kind {
    Tags { query: Query, version: u64 },
    Live(SearchSource),
}

struct Hits {
    gen: u64,
    sort: SearchSort,
    found: Arc<Mutex<Found>>,
    kind: Kind,
    sent: Option<(usize, bool)>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Hits {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Hits {
    fn new(gen: u64, sort: SearchSort, kind: Kind) -> Self {
        Self { gen, sort, found: Arc::default(), kind, sent: None, cancel: Arc::default() }
    }

    fn running(&self) -> bool {
        matches!(self.kind, Kind::Live(_)) && self.sent.is_none_or(|(_, done)| !done)
    }

    fn rows(&self, from: u64, to: u64) -> Vec<SearchRow> {
        let total = self.sent.map_or(0, |(n, _)| n) as u64;
        let end = to.min(from.saturating_add(MAX_ROWS)).min(total);
        let f = self.found.lock().unwrap_or_else(|e| e.into_inner());
        f.hits.get(from as usize..end as usize).unwrap_or_default().iter().map(|h| h.row.clone()).collect()
    }

    fn publish(&mut self, send: &mut dyn FnMut(SearchEvent)) {
        let mut f = self.found.lock().unwrap_or_else(|e| e.into_inner());
        let (total, done, folders) = (f.hits.len(), f.done, f.folders);
        if self.sent == Some((total, done)) {
            return;
        }
        find::sort(&mut f.hits, self.sort);
        let starts = (self.sort.key == SearchKey::Folder).then(|| find::groups(&f.hits));
        let first: Vec<SearchRow> = f.hits.iter().take(FIRST_PAGE as usize).map(|h| h.row.clone()).collect();
        let warning = if done { f.error.take() } else { None };
        drop(f);
        self.sent = Some((total, done));
        let gen = self.gen;
        send(match self.kind {
            Kind::Live(source) => SearchEvent::Found { gen, total: total as u64, folders, done, source, warning },
            Kind::Tags { version, .. } => SearchEvent::Done { gen, total: total as u64, version },
        });
        if let Some(starts) = starts.filter(|s| !s.is_empty()) {
            send(SearchEvent::Groups { gen, starts });
        }
        if !first.is_empty() {
            send(SearchEvent::Rows { gen, from: 0, rows: first });
        }
    }
}

fn final_folder(folder: &FsPath) -> Option<FsPath> {
    let real = std::fs::canonicalize(flit_platform::std_path(folder)).ok()?;
    let real = FsPath::parse(real.to_str()?.strip_prefix(r"\\?\")?)?;
    (real.kind() == PathKind::Drive && real.as_bytes()[0].eq_ignore_ascii_case(&folder.as_bytes()[0])).then_some(real)
}

fn follow_links(scope: &mut SearchScope) {
    if let SearchScope::Indexed(folder) = scope {
        *scope = match folder.to_windows().and_then(|path| final_folder(&path)) {
            Some(real) => SearchScope::Indexed(Location::Local(real)),
            None => SearchScope::Walk(folder.clone()),
        };
    }
}

enum Link<C> {
    Remote { conn: C, frame: Vec<u8>, alive: Arc<AtomicBool>, version: u32 },
    Local { session: Session, latest: Arc<WindowSearch> },
}

impl<C> Drop for Link<C> {
    fn drop(&mut self) {
        if let Link::Remote { alive, .. } = self {
            alive.store(false, Ordering::Release);
        }
    }
}

struct Worker<P: SearchPlatform> {
    rx: Receiver<Cmd>,
    me: Sender<Cmd>,
    out: Out,
    wake: Wake,
    utc_offset: fn() -> i32,
    remote_failed: Option<String>,
    failed_at: Option<Instant>,
    retry: Duration,
    indexing: bool,
    portable: bool,
    tags_enabled: bool,
    local: Option<Arc<SharedIndex>>,
    idle: Duration,
    idle_since: Option<Instant>,
    links: HashMap<WindowId, Link<Conn<P>>>,
    last_query: HashMap<WindowId, SearchRequest>,
    latests: HashMap<WindowId, Arc<WindowSearch>>,
    tags: TagCell,
    hits: HashMap<WindowId, Hits>,
    connect: Connect<P>,
    fallback: Fallback<P>,
}

fn greet<C: Duplex>(connect: &dyn Fn() -> Result<C, PlatformError>, version: u32) -> Result<(C, u32), String> {
    let mut conn = connect().map_err(|e| format!("flit-indexd is not reachable: {}", e.message.trim()))?;
    conn.set_read_timeout(Some(HELLO_TIMEOUT));
    match handshake(&mut conn, &Hello::new(Protocol::Index, version)) {
        Ok(_) => Ok((conn, version)),
        Err(ProtoError::VersionMismatch { theirs, .. }) if (WITHOUT_CLOSE..version).contains(&theirs) => greet(connect, theirs),
        Err(e @ ProtoError::VersionMismatch { .. }) => {
            tracing::warn!("flit-indexd is from another Flit version ({e}); update Flit and the service together and restart the service");
            Err(format!("flit-indexd: {e}"))
        }
        Err(e) => Err(format!("flit-indexd: {e}")),
    }
}

fn reader<C: Duplex>(mut conn: C, window: WindowId, alive: Arc<AtomicBool>, out: Out, wake: Wake, me: Sender<Cmd>) {
    let mut buf = Vec::new();
    let lost = |why: String| {
        if alive.load(Ordering::Acquire) {
            let _ = me.send(Cmd::Lost(window, why));
        }
    };
    while alive.load(Ordering::Acquire) {
        conn.set_read_timeout(Some(IDLE_POLL));
        let mut first = [0u8; 1];
        match conn.read(&mut first) {
            Ok(1) => {}
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => continue,
            _ => return lost("the index service closed the connection".into()),
        }
        conn.set_read_timeout(Some(FRAME_TIMEOUT));
        match read_frame_limited::<_, Message>(&mut (&first[..]).chain(&mut conn), &mut buf, MAX_FRAME) {
            Ok(_) if !alive.load(Ordering::Acquire) => return,
            Ok(msg) => {
                if let Some(ev) = to_event(msg, SearchBackend::Service, &None) {
                    if out.send((window, ev)).is_err() {
                        return;
                    }
                    wake();
                }
            }
            Err(e) => return lost(format!("the index service connection failed: {e}")),
        }
    }
}

impl<P: SearchPlatform + FilePlatform + ProfilePlatform + 'static> Worker<P> {
    fn new(rx: Receiver<Cmd>, me: Sender<Cmd>, out: Out, wake: Wake, utc_offset: fn() -> i32, tags: TagCell) -> Self {
        Self {
            rx,
            me,
            out,
            wake,
            utc_offset,
            remote_failed: None,
            failed_at: None,
            retry: SERVICE_RETRY,
            indexing: true,
            portable: false,
            tags_enabled: true,
            local: None,
            idle: INDEX_IDLE,
            idle_since: None,
            links: HashMap::new(),
            last_query: HashMap::new(),
            latests: HashMap::new(),
            tags,
            hits: HashMap::new(),
            connect: Box::new(P::Service::connect),
            fallback: Box::new(|| Ok((P::FallbackIndex::new()?, P::cache_dir().map(|d| d.join("search"))))),
        }
    }

    fn tick_interval(&self) -> Option<Duration> {
        if self.hits.values().any(Hits::running) {
            Some(LIVE_TICK)
        } else if self.follows_local_index() || (self.tags_enabled && self.hits.values().any(|hit| matches!(hit.kind, Kind::Tags { .. }))) {
            Some(TICK)
        } else {
            self.idle_since.map(|since| self.idle.saturating_sub(since.elapsed()))
        }
    }

    fn run(&mut self) {
        loop {
            let message = match self.tick_interval() {
                Some(interval) => self.rx.recv_timeout(interval),
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(Cmd::Indexing(on)) => self.set_indexing(on),
                Ok(Cmd::Req(window, latest, req)) => self.request(window, latest, req),
                Ok(Cmd::Lost(window, why)) => self.lost(window, why),
                Ok(Cmd::Sizes(window, id, path, ctl)) => self.sizes(window, id, path, ctl),
                Ok(Cmd::Finished(window, gen)) => self.publish(window, gen),
                Ok(Cmd::Metadata { portable, tags }) => {
                    self.portable = portable;
                    self.tags_enabled = tags;
                }
                Ok(Cmd::Forget(window)) => {
                    self.links.remove(&window);
                    self.hits.remove(&window);
                    self.last_query.remove(&window);
                    self.latests.remove(&window);
                    self.retire_local();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            }
            self.tick();
        }
    }

    fn send(&self, window: WindowId, ev: SearchEvent) {
        if self.out.send((window, ev)).is_ok() {
            (self.wake)();
        }
    }

    fn sizes(&self, window: WindowId, id: u64, path: FsPath, ctl: OpCtl) {
        if !self.indexing || ctl.is_cancelled() {
            return;
        }
        let conn = match (&self.local, &self.remote_failed) {
            (Some(_), _) => None,
            (None, None) => match greet(&*self.connect, VERSION) {
                Ok((conn, VERSION)) => Some(conn),
                _ => return,
            },
            (None, Some(_)) => return,
        };
        let (local, out, wake) = (self.local.clone(), self.out.clone(), self.wake.clone());
        let answer = move || {
            let batch = match (local, conn) {
                (Some(index), _) => indexed_sizes(&index, &path, &ctl),
                (None, Some(conn)) => remote_sizes(conn, path, &ctl),
                (None, None) => None,
            };
            if let Some(batch) = batch.filter(|_| !ctl.is_cancelled()) {
                if out.send((window, SearchEvent::Sizes { id, batch })).is_ok() {
                    wake();
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("flit-index-sizes".into()).spawn(answer) {
            tracing::warn!("cannot read folder sizes from the index: {e}");
        }
    }

    fn publish(&mut self, window: WindowId, gen: u64) {
        if self.latests.get(&window).is_some_and(|latest| latest.generation.load(Ordering::Acquire) != gen) {
            return;
        }
        let out = self.out.clone();
        let Some(h) = self.hits.get_mut(&window).filter(|h| h.gen == gen) else { return };
        let mut sent = false;
        h.publish(&mut |ev| sent |= out.send((window, ev)).is_ok());
        if sent {
            (self.wake)();
        }
    }

    fn local_link(&mut self, latest: Arc<WindowSearch>) -> Result<Link<Conn<P>>, String> {
        let shared = match &self.local {
            Some(s) => s.clone(),
            None => {
                let shared = SharedIndex::new();
                let (source, snapshots) = (self.fallback)().map_err(|e| e.message)?;
                start_indexer(source, shared.clone(), snapshots).map_err(|e| e.message)?;
                self.local = Some(shared.clone());
                shared
            }
        };
        Ok(Link::Local { session: Session::new(shared, self.utc_offset).with_facets(latest.facets.clone()), latest })
    }

    fn retire_local(&mut self) {
        if self.remote_failed.is_some() {
            return;
        }
        let open = &self.last_query;
        self.links.retain(|window, link| !matches!(link, Link::Local { .. }) || open.contains_key(window));
        if !self.links.values().any(|link| matches!(link, Link::Local { .. })) {
            self.local = None;
        }
    }

    fn follows_local_index(&self) -> bool {
        let mut windows = self.links.iter().filter(|(_, link)| matches!(link, Link::Local { .. })).map(|(window, _)| window).peekable();
        let scanning = || self.local.as_ref().is_some_and(|index| index.status().1.iter().any(|v| matches!(v.state, VolumeState::Scanning { .. })));
        windows.peek().is_some() && (windows.any(|window| self.last_query.contains_key(window)) || scanning())
    }

    fn retire_idle_index(&mut self) {
        if self.local.is_none() || !self.last_query.is_empty() {
            self.idle_since = None;
        } else if self.idle_since.get_or_insert_with(Instant::now).elapsed() >= self.idle {
            self.links.retain(|_, link| !matches!(link, Link::Local { .. }));
            self.local = None;
            self.idle_since = None;
            for &window in self.latests.keys().filter(|window| !self.links.contains_key(window)) {
                self.report_empty_index(window);
            }
        }
    }

    fn report_empty_index(&self, window: WindowId) {
        self.send(window, SearchEvent::Status { backend: SearchBackend::Fallback, volumes: Vec::new(), note: self.remote_failed.clone() });
    }

    fn index_in_flit_lacks(&self, folder: &Location) -> bool {
        let Some(path) = folder.to_windows() else { return true };
        let ready = |v: &VolumeInfo| v.state == VolumeState::Ready && path.as_bytes().get(..v.id.len()).is_some_and(|drive| drive.eq_ignore_ascii_case(v.id.as_bytes()));
        !self.local.as_ref().is_some_and(|index| index.status().1.iter().any(ready))
    }

    fn release(&mut self, window: WindowId) {
        let gone = match self.links.get_mut(&window) {
            Some(Link::Remote { conn, frame, version, .. }) => *version == WITHOUT_CLOSE || write_frame_buffered(conn, &Message::Close, frame).is_err(),
            Some(Link::Local { session, latest }) => {
                session.handle(Message::Close, &latest.generation, &mut |_| {});
                false
            }
            None => false,
        };
        if gone {
            self.links.remove(&window);
        }
    }

    fn set_indexing(&mut self, on: bool) {
        if self.indexing == on {
            return;
        }
        self.indexing = on;
        let windows: Vec<(WindowId, Arc<WindowSearch>)> = self.latests.iter().map(|(w, l)| (*w, l.clone())).collect();
        for (window, latest) in windows {
            self.links.remove(&window);
            self.open(window, latest, None);
        }
        if !on {
            self.local = None;
        }
    }

    fn open(&mut self, window: WindowId, latest: Arc<WindowSearch>, query: Option<u64>) {
        if !self.indexing {
            self.send(window, SearchEvent::Status { backend: SearchBackend::Off, volumes: Vec::new(), note: None });
            return;
        }
        if self.service_due() && self.try_service(window) {
            return;
        }
        match self.local_link(latest) {
            Ok(link) => {
                self.links.insert(window, link);
                self.report_empty_index(window);
            }
            Err(e) => {
                let message = tr!(S::SearchErrorUnavailable, error = e);
                self.send(
                    window,
                    match query {
                        Some(gen) => SearchEvent::QueryError { gen, message },
                        None => SearchEvent::Status { backend: SearchBackend::Off, volumes: Vec::new(), note: Some(message) },
                    },
                );
            }
        }
    }

    fn service_due(&self) -> bool {
        self.remote_failed.is_none() || self.failed_at.is_some_and(|t| t.elapsed() >= self.retry)
    }

    fn fail_service(&mut self, why: String) {
        self.remote_failed = Some(why);
        self.failed_at = Some(Instant::now());
    }

    fn try_service(&mut self, window: WindowId) -> bool {
        match greet(&*self.connect, VERSION) {
            Ok((conn, version)) => {
                let alive = Arc::new(AtomicBool::new(true));
                if let Ok(read_half) = conn.try_clone() {
                    let (a, out, wake, me) = (alive.clone(), self.out.clone(), self.wake.clone(), self.me.clone());
                    let spawned = std::thread::Builder::new().name("flit-search-read".into()).spawn(move || reader(read_half, window, a, out, wake, me));
                    if spawned.is_ok() {
                        if self.remote_failed.take().is_some() {
                            tracing::info!("flit-indexd is reachable again; search uses the service");
                        }
                        self.failed_at = None;
                        self.links.insert(window, Link::Remote { conn, frame: Vec::new(), alive, version });
                        self.retire_local();
                        self.send(window, SearchEvent::Status { backend: SearchBackend::Service, volumes: Vec::new(), note: None });
                        return true;
                    }
                }
                self.fail_service("cannot read from flit-indexd".into());
            }
            Err(why) => {
                tracing::info!("search falls back to the in-process index: {why}");
                self.fail_service(why);
            }
        }
        false
    }

    fn request(&mut self, window: WindowId, latest: Arc<WindowSearch>, mut req: SearchRequest) {
        if let SearchRequest::Query { gen, .. } | SearchRequest::Rows { gen, .. } | SearchRequest::Folders { gen } | SearchRequest::Facets { gen, open: true } = &req {
            if latest.generation.load(Ordering::Acquire) != *gen {
                return;
            }
        }
        self.latests.insert(window, latest.clone());
        if let SearchRequest::Query { scope, .. } = &mut req {
            follow_links(scope);
        }
        if let SearchRequest::Indexing(on) = req {
            return self.set_indexing(on);
        }
        if matches!(req, SearchRequest::Query { .. }) {
            self.last_query.insert(window, req.clone());
        }
        if self.local_request(window, &latest, &req) {
            if matches!(req, SearchRequest::Query { .. }) {
                self.release(window);
            }
            return;
        }
        if req == SearchRequest::Close {
            self.last_query.remove(&window);
            self.release(window);
            return self.retire_local();
        }
        if !self.links.contains_key(&window) {
            self.open(window, latest.clone(), if let SearchRequest::Query { gen, .. } = &req { Some(*gen) } else { None });
        } else if self.indexing && matches!(req, SearchRequest::Query { .. }) && matches!(self.links.get(&window), Some(Link::Local { .. })) && self.service_due() {
            self.try_service(window);
        }
        if let (false, SearchRequest::Query { gen, .. }) = (self.indexing, &req) {
            return self.send(window, SearchEvent::Done { gen: *gen, total: 0, version: 0 });
        }
        if let (Some(Link::Local { .. }), SearchRequest::Query { scope, .. }) = (self.links.get(&window), &mut req) {
            if let SearchScope::Indexed(folder) = scope {
                if self.index_in_flit_lacks(folder) {
                    *scope = SearchScope::Walk(folder.clone());
                    self.local_request(window, &latest, &req);
                    return self.release(window);
                }
            }
        }
        let Some(msg) = to_message(&req) else { return };
        let note = self.remote_failed.clone();
        let (out, wake) = (self.out.clone(), self.wake.clone());
        match self.links.get_mut(&window) {
            Some(Link::Remote { conn, frame, .. }) => {
                if let Err(e) = write_frame_buffered(conn, &msg, frame) {
                    self.lost(window, format!("cannot send to flit-indexd: {e}"));
                }
            }
            Some(Link::Local { session, latest }) => {
                let mut sent = false;
                session.handle(msg, &latest.generation, &mut |m| {
                    if let Some(ev) = to_event(m, SearchBackend::Fallback, &note) {
                        sent |= out.send((window, ev)).is_ok();
                    }
                });
                if sent {
                    wake();
                }
            }
            None => {}
        }
    }

    fn local_request(&mut self, window: WindowId, latest: &Arc<WindowSearch>, req: &SearchRequest) -> bool {
        match req {
            SearchRequest::Query { gen, text, conditions, sort, scope, paths } => {
                self.hits.remove(&window);
                let folder = scope.folder().and_then(|f| f.to_windows());
                let shell = conditions.is_empty().then(|| query::shell_query(text, cfg!(windows), self.portable && folder.is_some())).flatten();
                if let Some(aqs) = shell {
                    let paths = paths.clone();
                    self.start_live(window, latest, *gen, *sort, SearchSource::Shell, move |keep_going, found| run_shell::<P>(folder.as_ref(), &aqs, &paths, keep_going, found));
                    return true;
                }
                match query::parse_with_conditions(text, conditions, Clock::system((self.utc_offset)())).map(|mut q| {
                    q.paths = paths.clone();
                    q
                }) {
                    Ok(q) if !self.tags_enabled && q.uses(&|f| matches!(f, query::Filter::Tag(_) | query::Filter::PortableTag(_))) => {
                        self.send(window, SearchEvent::QueryError { gen: *gen, message: S::ErrorsTagsDisabled.t().into() });
                        true
                    }
                    Ok(q) if q.has_metadata() => {
                        if !self.portable {
                            self.send(window, SearchEvent::QueryError { gen: *gen, message: S::PortableMetaDisabled.t().to_owned() });
                        } else if let Some(root) = folder {
                            let tags = self.tags.get();
                            self.start_live(window, latest, *gen, *sort, SearchSource::Walk, move |keep_going, found| {
                                let find_tag = |path: &FsPath, tag: &str| flit_core::tags::find(&tags.defs, tag).zip(P::file_key(path)).is_some_and(|(index, key)| tags.mask(key) & (1 << index) != 0);
                                find::walk_with_tags(&P::fs(), &root, &q, keep_going, found, &find_tag);
                            });
                        } else {
                            self.send(window, SearchEvent::QueryError { gen: *gen, message: S::PortableMetaSearchFolder.t().to_owned() });
                        }
                        true
                    }
                    Ok(mut q) if q.has_tags() => {
                        q.paths.under = folder;
                        self.run_tags(window, *gen, q, *sort);
                        true
                    }
                    Ok(q) => match (scope, folder) {
                        (SearchScope::Walk(_), Some(root)) => {
                            self.start_live(window, latest, *gen, *sort, SearchSource::Walk, move |keep_going, found| find::walk(&P::fs(), &root, &q, keep_going, found));
                            true
                        }
                        (SearchScope::Indexed(_), Some(root)) if q.uses(&|f| matches!(f, query::Filter::Created(..) | query::Filter::Accessed(..))) => {
                            self.start_live(window, latest, *gen, *sort, SearchSource::Walk, move |keep_going, found| find::walk(&P::fs(), &root, &q, keep_going, found));
                            true
                        }
                        _ if q.uses(&|f| matches!(f, query::Filter::Created(..) | query::Filter::Accessed(..))) => {
                            self.send(window, SearchEvent::QueryError { gen: *gen, message: S::SearchErrorTimestampsNeedFolder.t().into() });
                            true
                        }
                        _ => false,
                    },
                    Err(error) => {
                        self.send(window, SearchEvent::QueryError { gen: *gen, message: tr!(S::SearchErrorSyntaxPosition, position = error.position) });
                        true
                    }
                }
            }
            SearchRequest::Facets { gen, open: true } => {
                let current = || latest.facets.load(Ordering::Acquire) == *gen && latest.generation.load(Ordering::Acquire) == *gen;
                if !current() {
                    return true;
                }
                if self.tags_enabled {
                    self.send_tag_facets(window, *gen, &current);
                }
                let Some(h) = self.hits.get(&window).filter(|h| h.gen == *gen) else { return false };
                let f = h.found.lock().unwrap_or_else(|e| e.into_inner());
                let mut facets = flit_core::query_attrs::FacetCounts::default();
                for (i, hit) in f.hits.iter().enumerate() {
                    if i.is_multiple_of(4096) && !current() {
                        return true;
                    }
                    facets.add(&hit.row.name, hit.row.meta, (self.utc_offset)());
                }
                if current() {
                    self.send(window, SearchEvent::Facets { gen: *gen, counts: facets.finish() });
                }
                true
            }
            SearchRequest::Facets { open: false, .. } => !matches!(self.links.get(&window), Some(Link::Remote { .. })),
            SearchRequest::Folders { gen } => {
                let Some(h) = self.hits.get(&window).filter(|h| h.gen == *gen) else { return false };
                let f = h.found.lock().unwrap_or_else(|e| e.into_inner());
                let mut counts = std::collections::HashMap::<&[u8], u64>::new();
                for (i, h) in f.hits.iter().enumerate() {
                    if i.is_multiple_of(4096) && latest.generation.load(Ordering::Acquire) != *gen {
                        return true;
                    }
                    *counts.entry(&h.row.dir).or_default() += 1;
                }
                let counts = flit_core::query_attrs::finish_folder_counts(counts.into_iter().map(|(path, n)| (path.to_vec(), n)).collect());
                self.send(window, SearchEvent::Folders { gen: *gen, counts });
                true
            }
            SearchRequest::Rows { gen, from, to } => {
                let Some(h) = self.hits.get(&window).filter(|h| h.gen == *gen) else { return false };
                let rows = h.rows(*from, *to);
                if !rows.is_empty() {
                    self.send(window, SearchEvent::Rows { gen: *gen, from: *from, rows });
                }
                true
            }
            SearchRequest::Close => {
                self.hits.remove(&window);
                false
            }
            SearchRequest::Indexing(_) => false,
        }
    }

    fn start_live<F>(&mut self, window: WindowId, latest: &Arc<WindowSearch>, gen: u64, sort: SearchSort, source: SearchSource, body: F)
    where
        F: FnOnce(find::KeepGoing<'_>, &Mutex<Found>) + Send + 'static,
    {
        let hits = Hits::new(gen, sort, Kind::Live(source));
        let (found, cancel, latest, me) = (hits.found.clone(), hits.cancel.clone(), latest.clone(), self.me.clone());
        self.hits.insert(window, hits);
        let spawned = std::thread::Builder::new().name("flit-find".into()).spawn(move || {
            let started = Instant::now();
            let keep_going = || !cancel.load(Ordering::Acquire) && latest.generation.load(Ordering::Acquire) == gen;
            body(&keep_going, &found);
            let mut f = found.lock().unwrap_or_else(|e| e.into_inner());
            f.done = true;
            tracing::debug!("live search found {} items in {} folders in {:.1} ms", f.hits.len(), f.folders, started.elapsed().as_secs_f64() * 1e3);
            drop(f);
            let _ = me.send(Cmd::Finished(window, gen));
        });
        if let Err(e) = spawned {
            self.hits.remove(&window);
            self.send(window, SearchEvent::QueryError { gen, message: tr!(S::SearchErrorCannotStart, error = e) });
        }
    }

    fn send_tag_facets(&self, window: WindowId, gen: u64, current: &dyn Fn() -> bool) {
        let Some(SearchRequest::Query { text, conditions, scope, paths, .. }) = self.last_query.get(&window) else { return };
        let Ok(mut query) = query::parse_with_conditions(text, conditions, Clock::system((self.utc_offset)())) else { return };
        query.paths = paths.clone();
        let tags = self.tags.get();
        let folder = scope.folder().and_then(|f| f.to_windows());
        let mut counts = vec![0u64; tags.defs.len()];
        for (i, f) in tags.files.iter().filter(|f| f.present).enumerate() {
            if i.is_multiple_of(512) && !current() {
                return;
            }
            if folder.as_ref().is_some_and(|p| !f.path.is_inside(p)) {
                continue;
            }
            let (name, path) = (f.path.file_name(), f.path.as_bytes());
            let plain = query::Plain { name, lower_name: &lowercase(name), path, lower_path: &lowercase(path), size: f.meta.size, modified: f.meta.modified, dir: f.meta.attrs & flit_core::attr::DIR != 0 };
            let facts = query::Facts { attrs: f.meta.attrs, created: f.meta.created, depth: Some(f.path.components().count() as u32), ..Default::default() };
            if query.matches_with(&plain, facts, &|n| flit_core::tags::find(&tags.defs, n).is_some_and(|k| f.mask & (1 << k) != 0) || (n.is_empty() && f.mask != 0), &|_| false) {
                for k in flit_core::tags::bits(f.mask) {
                    if let Some(count) = counts.get_mut(k) {
                        *count += 1;
                    }
                }
            }
        }
        let counts = tags.defs.iter().zip(counts).filter(|(_, n)| *n > 0).map(|(tag, n)| (tag.name.clone(), n)).collect();
        if current() {
            self.send(window, SearchEvent::FacetTags { gen, counts });
        }
    }

    fn run_tags(&mut self, window: WindowId, gen: u64, query: Query, sort: SearchSort) {
        let tags = self.tags.get();
        match crate::tags::search(&tags, &query, sort) {
            Ok(rows) => {
                let mut hits = Hits::new(gen, sort, Kind::Tags { query, version: tags.version });
                {
                    let mut f = hits.found.lock().unwrap_or_else(|e| e.into_inner());
                    f.hits = rows.into_iter().map(Hit::new).collect();
                    f.done = true;
                }
                let out = self.out.clone();
                hits.publish(&mut |ev| {
                    let _ = out.send((window, ev));
                });
                (self.wake)();
                self.hits.insert(window, hits);
            }
            Err(message) => {
                self.hits.remove(&window);
                self.send(window, SearchEvent::QueryError { gen, message });
            }
        }
    }

    fn lost(&mut self, window: WindowId, why: String) {
        if !matches!(self.links.get(&window), Some(Link::Remote { .. })) {
            return;
        }
        tracing::warn!("{why}; switching to the in-process index");
        self.links.remove(&window);
        self.fail_service(why);
        let Some(query) = self.last_query.get(&window).cloned() else { return self.report_empty_index(window) };
        let latest = self.latests.get(&window).cloned().unwrap_or_default();
        self.open(window, latest.clone(), None);
        if !self.hits.contains_key(&window) {
            self.request(window, latest, query);
        }
    }

    fn tick(&mut self) {
        let version = self.tags.get().version;
        let current = |w: &WindowId, gen: u64| self.latests.get(w).is_some_and(|l| l.generation.load(Ordering::Acquire) == gen);
        let mut stale = Vec::new();
        let mut live = Vec::new();
        for (w, h) in &self.hits {
            match &h.kind {
                Kind::Tags { query, version: v } if self.tags_enabled && *v != version && current(w, h.gen) => stale.push((*w, h.gen, query.clone(), h.sort)),
                Kind::Live(_) if h.running() => live.push((*w, h.gen)),
                _ => {}
            }
        }
        for (window, gen, query, sort) in stale {
            self.run_tags(window, gen, query, sort);
        }
        for (window, gen) in live {
            self.publish(window, gen);
        }
        let note = self.remote_failed.clone();
        let mut sent = false;
        for (&window, link) in self.links.iter_mut() {
            if let Link::Local { session, latest } = link {
                session.tick(&latest.generation, &mut |m| {
                    if let Some(ev) = to_event(m, SearchBackend::Fallback, &note) {
                        sent |= self.out.send((window, ev)).is_ok();
                    }
                });
            }
        }
        if sent {
            (self.wake)();
        }
        self.retire_idle_index();
    }
}

fn run_shell<P: SearchPlatform>(folder: Option<&FsPath>, aqs: &str, paths: &flit_core::query_attrs::SearchPaths, keep_going: find::KeepGoing<'_>, found: &Mutex<Found>) {
    let mut batch = Vec::new();
    let flush = |batch: &mut Vec<Hit>| found.lock().unwrap_or_else(|e| e.into_inner()).hits.append(batch);
    let result = P::shell_search(folder, aqs, keep_going, &mut |path, meta| {
        if paths.rejects(path.as_bytes()) {
            return;
        }
        let dir = path.parent().map(|p| p.as_bytes().to_vec()).unwrap_or_default();
        batch.push(Hit::new(SearchRow { name: path.file_name().to_vec(), dir, meta }));
        if batch.len() >= FIRST_PAGE as usize {
            flush(&mut batch);
        }
    });
    flush(&mut batch);
    if let Err(e) = result {
        tracing::warn!("shell search: {e}");
        let message = if cfg!(windows) { tr!(S::SearchErrorShell, error = e.message.trim()) } else { flit_core::i18n::localize(e.message.trim()).into_owned() };
        found.lock().unwrap_or_else(|e| e.into_inner()).error = Some(message);
    }
}

#[cfg(test)]
#[path = "../test/search_client.rs"]
mod tests;
