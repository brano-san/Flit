use crate::engine::{order_of, Engine, ResultSet, Visibility};
use crate::index::{IndexSink, Order, VolumeIndex, FRESH_CHUNK};
use crate::proto::{Message, Sort, VolumeInfo};
use crate::query::{self, Clock, Query};
use flit_core::attr;
use flit_core::query_attrs::{Facets, FolderCounts};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

pub const FIRST_PAGE: u64 = 64;
const REFRESH_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct SharedIndex {
    engine: RwLock<Engine>,
    status: Mutex<(u64, Vec<VolumeInfo>)>,
}

impl SharedIndex {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn read(&self) -> RwLockReadGuard<'_, Engine> {
        self.engine.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn write(&self) -> RwLockWriteGuard<'_, Engine> {
        self.engine.write().unwrap_or_else(|e| e.into_inner())
    }

    pub fn read_sorted(&self, sort: Sort) -> RwLockReadGuard<'_, Engine> {
        let order = order_of(sort.key);
        loop {
            let engine = self.read();
            if engine.has_order(order) {
                return engine;
            }
            drop(engine);
            self.write().build_order(order);
        }
    }

    pub fn compact(&self, id: &str) -> bool {
        let (revision, epoch, records, live, name_bytes, mut copy) = {
            let engine = self.read();
            let Some(v) = engine.volumes.iter().find(|v| v.id == id && v.pending() == 0) else { return false };
            (v.snapshot_revision().clone(), v.epoch, v.len(), v.live(), v.lower.len(), VolumeIndex::new(&v.id, &v.root, v.sep))
        };
        let same = |v: &VolumeIndex| v.id == id && v.epoch == epoch && Arc::ptr_eq(v.snapshot_revision(), &revision);
        copy.reserve(live + 1, name_bytes);
        for from in (0..records).step_by(FRESH_CHUNK) {
            let engine = self.read();
            let Some(v) = engine.volumes.iter().find(|v| same(v)) else { return false };
            for i in from..(from + FRESH_CHUNK).min(records) {
                if v.attrs[i].bits() & attr::DELETED == 0 {
                    copy.upsert(&v.record(i as u32));
                }
            }
        }
        copy.commit();
        for order in [Order::Path, Order::Size, Order::Modified] {
            if self.read().volumes.iter().any(|v| same(v) && v.has_order(order)) {
                copy.build_order(order);
            }
        }
        copy.shrink();
        copy.epoch = epoch + 1;
        let mut engine = self.write();
        let Some(v) = engine.volumes.iter_mut().find(|v| same(v)) else { return false };
        let sparse = std::mem::replace(v, copy);
        engine.version += 1;
        drop(engine);
        drop(sparse);
        true
    }

    pub fn set_volume(&self, info: VolumeInfo) {
        let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
        match st.1.iter_mut().find(|v| v.id == info.id) {
            Some(v) if *v == info => return,
            Some(v) => *v = info,
            None => st.1.push(info),
        }
        st.0 += 1;
    }

    pub fn remove_volume(&self, id: &str) {
        {
            let mut e = self.write();
            let before = e.volumes.len();
            e.volumes.retain(|v| v.id != id);
            e.version += (e.volumes.len() != before) as u64;
        }
        let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
        let before = st.1.len();
        st.1.retain(|v| v.id != id);
        st.0 += (st.1.len() != before) as u64;
    }

    pub fn status(&self) -> (u64, Vec<VolumeInfo>) {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn status_since(&self, seen: u64) -> Option<(u64, Vec<VolumeInfo>)> {
        let status = self.status.lock().unwrap_or_else(|e| e.into_inner());
        (status.0 != seen).then(|| status.clone())
    }
}

struct Current {
    gen: u64,
    version: u64,
    search: Option<Search>,
}

struct Search {
    query: Query,
    sort: Sort,
    results: Option<Results>,
}

struct Results {
    set: ResultSet,
    facets: Option<Facets>,
    folders: Option<FolderCounts>,
}

enum Page {
    Rows(u64, u64),
    Refresh,
}

pub struct Session {
    shared: Arc<SharedIndex>,
    utc_offset: fn() -> i32,
    facets_open: Arc<AtomicU64>,
    current: Option<Box<Current>>,
    access: Option<Arc<dyn Visibility>>,
    status_seen: u64,
    refreshed: Instant,
}

impl Session {
    pub fn new(shared: Arc<SharedIndex>, utc_offset: fn() -> i32) -> Self {
        Self { shared, utc_offset, facets_open: Arc::default(), current: None, access: None, status_seen: 0, refreshed: Instant::now() }
    }

    pub fn with_facets(mut self, facets_open: Arc<AtomicU64>) -> Self {
        self.facets_open = facets_open;
        self
    }

    pub fn with_access(mut self, access: Option<Arc<dyn Visibility>>) -> Self {
        self.access = access;
        self
    }

    pub fn handle(&mut self, msg: Message, latest: &AtomicU64, out: &mut dyn FnMut(Message)) {
        match msg {
            Message::Query { gen, text, conditions, sort, paths } => {
                if latest.load(Ordering::Acquire) != gen {
                    return;
                }
                let search = match query::parse_with_conditions(&text, &conditions, Clock::system((self.utc_offset)())) {
                    Ok(mut query) => {
                        query.paths = paths;
                        Some(Search { query, sort, results: None })
                    }
                    Err(error) => {
                        out(Message::Error { gen, message: error.to_string() });
                        None
                    }
                };
                self.current = Some(Box::new(Current { gen, version: 0, search }));
                self.send_page(latest, Page::Rows(0, FIRST_PAGE), out);
            }
            Message::GetRows { gen, from, to } if self.current.as_ref().is_some_and(|c| c.gen == gen) => {
                self.send_page(latest, Page::Rows(from, to), out);
            }
            Message::GetFacets { gen, open: true } | Message::GetFolders { gen } => {
                let facets = matches!(msg, Message::GetFacets { .. });
                let cancel = || latest.load(Ordering::Acquire) != gen || (facets && self.facets_open.load(Ordering::Acquire) != gen);
                if cancel() {
                    return;
                }
                let engine = self.shared.read();
                let Some(c) = self.current.as_mut().filter(|c| c.gen == gen && c.version == engine.version) else { return };
                let Some(results) = c.search.as_mut().and_then(|s| s.results.as_mut()) else { return };
                if facets {
                    if results.facets.is_none() {
                        results.facets = engine.result_facets(&results.set, (self.utc_offset)(), &cancel);
                    }
                    drop(engine);
                    if let Some(counts) = results.facets.as_ref().filter(|_| !cancel()) {
                        out(Message::Facets { gen, counts: counts.clone() });
                    }
                } else {
                    if results.folders.is_none() {
                        results.folders = engine.result_folders(&results.set, &cancel);
                    }
                    drop(engine);
                    if let Some(counts) = results.folders.as_ref().filter(|_| !cancel()) {
                        out(Message::Folders { gen, counts: counts.clone() });
                    }
                }
            }
            Message::Close => self.current = None,
            Message::GetSizes { path } => {
                let found = crate::sizes::sizes(&self.shared, &path, self.access.as_deref(), &|| false, out);
                out(Message::SizesDone { found });
            }
            _ => {}
        }
    }

    pub fn tick(&mut self, latest: &AtomicU64, out: &mut dyn FnMut(Message)) {
        if let Some((version, volumes)) = self.shared.status_since(self.status_seen) {
            self.status_seen = version;
            out(Message::IndexStatus { volumes });
        }
        if self.current.is_some() && self.refreshed.elapsed() >= REFRESH_EVERY {
            self.send_page(latest, Page::Refresh, out);
        }
    }

    fn send_page(&mut self, latest: &AtomicU64, page: Page, out: &mut dyn FnMut(Message)) {
        let Some(c) = &mut self.current else { return };
        let gen = c.gen;
        let cancel = || latest.load(Ordering::Acquire) != gen;
        if cancel() {
            return;
        }
        let engine = match &c.search {
            Some(s) => self.shared.read_sorted(s.sort),
            None => self.shared.read(),
        };
        if cancel() {
            return;
        }
        let (from, to) = match page {
            Page::Refresh if c.version == engine.version => return,
            Page::Refresh => (0, FIRST_PAGE),
            Page::Rows(from, to) => (from, to),
        };
        let Some(search) = &mut c.search else {
            self.refreshed = Instant::now();
            c.version = engine.version;
            drop(engine);
            if !cancel() {
                out(Message::QueryDone { gen, total: 0, version: c.version });
            }
            return;
        };
        let refresh = c.version != engine.version || search.results.is_none();
        if refresh {
            self.refreshed = Instant::now();
            let Some(set) = engine.search_as(&search.query, search.sort, self.access.as_deref(), &cancel) else { return };
            c.version = engine.version;
            search.results = Some(Results { set, facets: None, folders: None });
        }
        let Some(Results { set, .. }) = &mut search.results else { return };
        let groups = if refresh { engine.groups_until(set, &cancel) } else { None };
        let Some((entries, dirs)) = engine.rows_until(set, from, to, &cancel) else { return };
        drop(engine);
        if cancel() {
            return;
        }
        if refresh {
            out(Message::QueryDone { gen, total: set.total, version: c.version });
            if let Some(starts) = groups {
                out(Message::Groups { gen, starts });
            }
        }
        if !entries.is_empty() {
            out(Message::Rows { gen, from, entries, dirs });
        }
    }
}

#[cfg(test)]
#[path = "../test/session.rs"]
mod tests;
