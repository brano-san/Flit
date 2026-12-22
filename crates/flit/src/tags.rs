use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use flit_core::hash::FxHashMap;
use flit_core::open::{self, Open};
use flit_core::i18n::S;
use flit_core::tags::{self, FileKey, TagCell, TagEvent, TagRequest, TagStore, Tagged, Tags, COLORS};
use flit_core::ui::{SearchKey, SearchRow, SearchSort};
use flit_core::{FsPath, Meta};
use flit_platform::{FilePlatform, PlatformError, ProfilePlatform, Resolved, ShellPlatform, Wake, WindowId};
use flit_search::index::lowercase;
use flit_search::query::{Filter, Plain, Query};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::{fs, io};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const FILE_VERSION: u32 = 1;
const MIGRATIONS: [crate::schema::Step; 0] = [];
const RECHECK_EVERY: Duration = Duration::from_secs(120);

#[derive(Serialize, Deserialize)]
struct TagFile<T> {
    version: u32,
    store: T,
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    pub changed: bool,
    pub files: Vec<(FsPath, u32)>,
    pub dropped: Option<usize>,
    pub status: Option<String>,
    tagged: bool,
}

#[derive(Default)]
struct Transaction {
    lock: Option<fs::File>,
    previous: Option<TagStore>,
    refreshed: bool,
    stale: bool,
}

pub struct Book {
    pub store: TagStore,
    seen: FxHashMap<FileKey, (Meta, bool)>,
    version: u64,
    file: Option<PathBuf>,
    unavailable: Option<String>,
    key_of: fn(&FsPath) -> Option<FileKey>,
    resolve: fn(&[(FileKey, &FsPath)]) -> Vec<Resolved>,
    unix: bool,
    sync: fn(&FsPath, &[String], &[String]),
}

fn moved_path(path: &FsPath, from: &FsPath, to: &FsPath) -> Option<FsPath> {
    let same = |a: &[u8], b: &[u8]| if path.case_sensitive() { a == b } else { a.eq_ignore_ascii_case(b) };
    let (p, f) = (path.as_bytes(), from.as_bytes());
    if same(p, f) {
        return Some(to.clone());
    }
    let sep = [path.sep()];
    let (f, t) = (f.strip_suffix(&sep).unwrap_or(f), to.as_bytes().strip_suffix(&sep).unwrap_or(to.as_bytes()));
    let rest = p.get(f.len()..).filter(|r| same(&p[..f.len()], f) && r.first() == Some(&sep[0]))?;
    FsPath::parse_bytes(&[t, rest].concat())
}

impl Book {
    pub fn load(file: Option<PathBuf>, key_of: fn(&FsPath) -> Option<FileKey>, resolve: fn(&[(FileKey, &FsPath)]) -> Vec<Resolved>) -> Self {
        let (store, unavailable) = match file.as_deref().map(Self::locked_store).transpose() {
            Ok(loaded) => (loaded.map(|(_, store)| store).unwrap_or_default(), None),
            Err(e) => (TagStore::default(), Some(e.to_string())),
        };
        Self { store, unavailable, seen: FxHashMap::default(), version: 0, file, key_of, resolve, unix: false, sync: |_, _, _| {} }
    }

    fn persistent<P: FilePlatform + ProfilePlatform>() -> Self {
        let mut book = Self::load(state_file::<P>(), P::file_key, P::resolve_files).on_unix(P::caps().unix_paths).syncing(P::sync_tag_names);
        if book.file.is_none() {
            book.unavailable = Some(io::Error::from(io::ErrorKind::NotFound).to_string());
        }
        book
    }

    fn locked_store(path: &Path) -> io::Result<(fs::File, TagStore)> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let lock = fs::File::options().create(true).truncate(false).read(true).write(true).open(path.with_extension("lock"))?;
        lock.lock()?;
        let decode = |b: &[u8]| postcard::from_bytes::<TagFile<TagStore>>(b).ok().filter(|t| t.version == FILE_VERSION && t.store.tags.len() <= tags::MAX_TAGS).map(|t| t.store);
        let store = crate::schema::load(path, FILE_VERSION, &MIGRATIONS, decode)?.unwrap_or_default();
        Ok((lock, store))
    }

    fn refresh(&mut self) -> io::Result<Transaction> {
        if let Some(error) = &self.unavailable {
            return Err(io::Error::other(error.clone()));
        }
        let Some(path) = &self.file else { return Ok(Transaction::default()) };
        let (lock, store) = Self::locked_store(path)?;
        let refreshed = store != self.store;
        let stale = !store.tags.starts_with(&self.store.tags);
        if refreshed {
            self.seen.clear();
        }
        let previous = Some(std::mem::replace(&mut self.store, store));
        Ok(Transaction { lock: Some(lock), previous, refreshed, stale })
    }

    fn commit(&mut self, transaction: Transaction) -> io::Result<()> {
        let saved = self.save();
        if saved.is_err() {
            if let Some(previous) = transaction.previous {
                self.store = previous;
                self.seen.clear();
            }
        }
        drop(transaction.lock);
        saved
    }

    pub fn syncing(mut self, sync: fn(&FsPath, &[String], &[String])) -> Self {
        self.sync = sync;
        self
    }

    fn names(&self, mask: u32) -> Vec<String> {
        tags::bits(mask).filter_map(|k| self.store.tags.get(k)).map(|t| t.name.clone()).collect()
    }

    fn sync_files<'a>(&self, files: impl Iterator<Item = (&'a FsPath, u32)>, gone: &[String]) {
        let drop: Vec<String> = self.store.tags.iter().map(|t| t.name.clone()).chain(gone.iter().cloned()).collect();
        for (path, mask) in files {
            (self.sync)(path, &drop, &self.names(mask));
        }
    }

    pub fn on_unix(mut self, unix: bool) -> Self {
        self.unix = unix;
        self
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.file else { return Ok(()) };
        let bytes = postcard::to_stdvec(&TagFile { version: FILE_VERSION, store: &self.store }).map_err(io::Error::other)?;
        crate::settings::write_atomic(path, &bytes)
    }

    pub fn publish(&mut self) -> Arc<Tags> {
        self.version += 1;
        Arc::new(Tags::new(self.version, &self.store, &self.seen))
    }

    fn learn(&mut self, keys: Vec<FileKey>) -> bool {
        let found = (self.resolve)(&keys.iter().map(|k| (*k, &self.store.files[k].path)).collect::<Vec<_>>());
        let mut changed = false;
        for (k, r) in keys.into_iter().zip(found) {
            let seen = match r {
                Resolved::Found(path, meta) => {
                    if let Some(t) = self.store.files.get_mut(&k).filter(|t| t.path != path) {
                        t.path = path;
                        changed = true;
                    }
                    (meta, true)
                }
                Resolved::Gone => {
                    changed |= self.store.files.remove(&k).is_some();
                    self.seen.remove(&k);
                    continue;
                }
                Resolved::Unavailable => (Meta::default(), false),
            };
            changed |= self.seen.insert(k, seen) != Some(seen);
        }
        changed
    }

    fn learn_new(&mut self) {
        let fresh: Vec<FileKey> = self.store.files.keys().filter(|k| !self.seen.contains_key(k)).copied().collect();
        if !fresh.is_empty() {
            self.learn(fresh);
        }
    }

    fn trim_file_tables(&mut self) {
        fn trim<T>(table: &mut FxHashMap<FileKey, T>) {
            if table.capacity() >= 4096 && table.len() <= table.capacity() / 4 {
                table.shrink_to_fit();
            }
        }
        trim(&mut self.store.files);
        trim(&mut self.seen);
    }

    pub fn recheck(&mut self) -> io::Result<bool> {
        let transaction = self.refresh()?;
        let refreshed = transaction.refreshed;
        let all: Vec<FileKey> = self.store.files.keys().copied().collect();
        let changed = !all.is_empty() && self.learn(all);
        if changed {
            self.trim_file_tables();
            self.commit(transaction)?;
        }
        Ok(changed || refreshed)
    }

    fn set(&mut self, items: Vec<FsPath>, tag: usize, on: Option<bool>, out: &mut Outcome) {
        if tag >= self.store.tags.len() {
            out.status = Some(S::ErrorsTagsGone.en().into());
            return;
        }
        let mut refused = 0;
        let resolved: Vec<_> = items
            .into_iter()
            .filter_map(|item| match (self.key_of)(&item) {
                Some(key) => Some((item, key)),
                None => {
                    refused += 1;
                    None
                }
            })
            .collect();
        let on = on.unwrap_or_else(|| resolved.iter().any(|(_, key)| self.store.files.get(key).is_none_or(|f| f.mask & (1 << tag) == 0)));
        for (item, key) in resolved {
            let mask = self.store.update(key, item.clone(), |m| if on { m | 1 << tag } else { m & !(1 << tag) });
            if mask == 0 {
                self.seen.remove(&key);
            }
            out.files.push((item, mask));
            out.changed = true;
        }
        if refused > 0 {
            out.status = Some(tags::not_taggable(self.unix).en().into());
        }
    }

    fn moved(&mut self, pairs: Vec<(FsPath, FsPath)>, copy: bool, out: &mut Outcome) {
        for (from, to) in pairs {
            let hits: Vec<(FileKey, Tagged)> = self.store.files.iter().filter_map(|(k, t)| Some((*k, Tagged { mask: t.mask, path: moved_path(&t.path, &from, &to)? }))).collect();
            out.changed |= !hits.is_empty();
            for (key, t) in hits {
                let now = (self.key_of)(&t.path);
                if !copy && now != Some(key) {
                    self.store.files.remove(&key);
                    self.seen.remove(&key);
                }
                let Some(now) = now else { continue };
                let mask = self.store.update(now, t.path.clone(), |m| m | t.mask);
                out.files.push((t.path, mask));
            }
        }
    }

    pub fn apply(&mut self, req: TagRequest) -> Outcome {
        match self.try_apply(req) {
            Ok(out) => out,
            Err(e) => Outcome { status: Some(flit_core::tr!(S::ErrorsTagsWriteFailed, error = e)), ..Outcome::default() },
        }
    }

    fn try_apply(&mut self, req: TagRequest) -> io::Result<Outcome> {
        let transaction = self.refresh()?;
        let refreshed = transaction.refreshed;
        if transaction.stale && matches!(req, TagRequest::Set { .. } | TagRequest::Rename { .. } | TagRequest::Recolor { .. } | TagRequest::Delete(_)) {
            return Ok(Outcome { changed: true, status: Some(S::ErrorsTagsGone.en().into()), ..Outcome::default() });
        }
        let mut out = Outcome::default();
        let renamed = match &req {
            TagRequest::Rename { tag, .. } | TagRequest::Delete(tag) => self.store.tags.get(*tag).map(|t| (*tag, t.name.clone())),
            _ => None,
        };
        let holders: Vec<_> = renamed.as_ref().map(|(k, _)| self.store.files.iter().filter(|(_, t)| t.mask & 1 << k != 0).map(|(key, t)| (*key, t.path.clone())).collect()).unwrap_or_default();
        match req {
            TagRequest::Set { items, tag, on } => self.set(items, tag, Some(on), &mut out),
            TagRequest::Toggle { items, name } => {
                if let Some(tag) = tags::find(&self.store.tags, &name) {
                    self.set(items, tag, None, &mut out);
                } else {
                    out.status = Some(S::ErrorsTagsGone.en().into());
                }
            }
            TagRequest::Clear(items) => {
                for item in items {
                    if let Some(key) = (self.key_of)(&item).filter(|k| self.store.files.remove(k).is_some()) {
                        self.seen.remove(&key);
                        out.files.push((item, 0));
                        out.changed = true;
                    }
                }
            }
            TagRequest::Create { name, color, assign } => match self.store.add(&name, color) {
                Ok(k) => {
                    out.changed = true;
                    self.set(assign, k, Some(true), &mut out);
                }
                Err(e) => out.status = Some(e.into()),
            },
            TagRequest::Rename { tag, name } => match self.store.rename(tag, &name) {
                Ok(()) => out.changed = true,
                Err(e) => out.status = Some(e.into()),
            },
            TagRequest::Recolor { tag, color } => {
                self.store.recolor(tag, color);
                out.changed = true;
            }
            TagRequest::Delete(k) => {
                if self.store.delete(k) {
                    self.seen.retain(|key, _| self.store.files.contains_key(key));
                    out.changed = true;
                    out.dropped = Some(k);
                }
            }
            TagRequest::Moved { pairs, copy } => self.moved(pairs, copy, &mut out),
            TagRequest::Command { name, items } => self.command(&name, items, &mut out),
            TagRequest::ChangeImport { before, after } => {
                let keep = before.len().min(after.len());
                let removed = self.store.files.values().any(|f| u64::from(f.mask) >> after.len().min(tags::MAX_TAGS) != 0);
                let same_names = before[..keep].iter().zip(&after[..keep]).all(|(a, b)| a.name == b.name);
                if before == self.store.tags && after.len() <= tags::MAX_TAGS && same_names && !removed {
                    self.store.tags = after;
                    out.changed = true;
                } else {
                    out.status = Some(S::SettingsPageImportStale.en().into());
                }
            }
        }
        if out.changed {
            let gone: Vec<String> = renamed.map(|(_, name)| name).into_iter().collect();
            let edited = out.files.iter().map(|(path, mask)| (path, *mask));
            let renamed = holders.iter().map(|(key, path)| (path, self.store.files.get(key).map_or(0, |t| t.mask)));
            let sync: Vec<_> = edited.chain(renamed).collect();
            self.learn_new();
            self.trim_file_tables();
            self.commit(transaction)?;
            self.sync_files(sync.into_iter(), &gone);
        }
        out.changed |= refreshed;
        Ok(out)
    }

    fn command(&mut self, name: &str, items: Vec<FsPath>, out: &mut Outcome) {
        let k = match tags::find(&self.store.tags, name) {
            Some(k) => k,
            None => match self.store.add(name, COLORS[self.store.tags.len() % COLORS.len()].1) {
                Ok(k) => k,
                Err(e) => return out.status = Some(e.into()),
            },
        };
        out.changed = true;
        let n = items.len();
        self.set(items, k, Some(true), out);
        if out.status.is_none() {
            out.tagged = true;
            out.status = Some(flit_core::trn!(flit_core::i18n::P::SidebarTagTagged, n, tag = self.store.tags[k].name));
        }
    }
}

fn state_file<P: ProfilePlatform>() -> Option<PathBuf> {
    P::state_dir().map(|d| d.join("tags.bin"))
}

pub fn command_items<P: ShellPlatform>(o: &Open) -> Vec<FsPath> {
    o.paths.iter().filter_map(|raw| open::resolve(raw, o.cwd.as_deref(), &P::known_folder).ok()?.to_windows()).collect()
}

pub fn run_command<P: FilePlatform + ProfilePlatform + ShellPlatform>(o: &Open) -> Result<String, String> {
    if let Some(text) = crate::settings::file::<P>().and_then(|path| crate::settings::read(&path).ok().flatten()) {
        if flit_core::ui::settings::parse(&text).value(flit_core::ui::settings::TAGS_ENABLED) == Some(&flit_core::ui::Value::Bool(false)) {
            return Err(S::ErrorsTagsDisabled.t().to_owned());
        }
    }
    let mut book = Book::persistent::<P>();
    let items = command_items::<P>(o);
    if items.is_empty() {
        return Err(S::SidebarTagNeedsArgs.t().into());
    }
    let out = book.apply(TagRequest::Command { name: o.tag.clone().unwrap_or_default(), items });
    let status = out.status.unwrap_or_default();
    if out.files.is_empty() {
        Err(status)
    } else {
        Ok(status)
    }
}

pub struct TagWorker {
    tx: Sender<(Option<WindowId>, TagRequest)>,
    pub events: Receiver<(Option<WindowId>, TagEvent)>,
    cell: TagCell,
    unsaved: Arc<AtomicUsize>,
}

impl TagWorker {
    fn recheck(book: &mut Book, last_error: &mut Option<String>) -> Outcome {
        match book.recheck() {
            Ok(changed) => {
                *last_error = None;
                Outcome { changed, ..Outcome::default() }
            }
            Err(error) => {
                let message = error.to_string();
                if last_error.as_ref() == Some(&message) {
                    return Outcome::default();
                }
                *last_error = Some(message);
                Outcome { status: Some(flit_core::tr!(S::ErrorsTagsWriteFailed, error = error)), ..Outcome::default() }
            }
        }
    }

    pub fn start<P: FilePlatform + ProfilePlatform>(cell: TagCell, wake: Wake) -> Result<Self, PlatformError> {
        Self::with_book(Book::persistent::<P>(), cell, wake)
    }

    fn with_book(mut book: Book, cell: TagCell, wake: Wake) -> Result<Self, PlatformError> {
        cell.set(book.publish());
        let (tx, rx) = unbounded::<(Option<WindowId>, TagRequest)>();
        let (out, events) = unbounded();
        let shared = cell.clone();
        let unsaved = Arc::new(AtomicUsize::new(0));
        let left = unsaved.clone();
        let run = move || {
            let publish = |book: &mut Book, files: Vec<(FsPath, u32)>, dropped: Option<usize>| {
                let tags = book.publish();
                shared.set(tags.clone());
                out.send((None, TagEvent::Changed { tags, files, dropped })).is_ok()
            };
            let mut last_error = None;
            let mut request = None;
            loop {
                let (window, o) = match request {
                    Some((window, req)) => {
                        let outcome = book.apply(req);
                        left.fetch_sub(1, Ordering::Release);
                        (window, outcome)
                    }
                    None => (None, Self::recheck(&mut book, &mut last_error)),
                };
                let notify = o.changed || o.status.is_some();
                if o.changed && !publish(&mut book, o.files, o.dropped) {
                    return;
                }
                if let Some(s) = o.status {
                    if out.send((window, if o.tagged { TagEvent::Status(s) } else { TagEvent::Error(s) })).is_err() {
                        return;
                    }
                }
                if notify {
                    wake();
                }
                request = match rx.recv_timeout(RECHECK_EVERY) {
                    Ok(req) => Some(req),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
            }
        };
        std::thread::Builder::new().name("flit-tags".into()).spawn(run).map_err(|e| PlatformError::new(-1, format!("cannot start flit-tags: {e}")))?;
        Ok(Self { tx, events, cell, unsaved })
    }

    pub fn submit(&self, window: Option<WindowId>, req: TagRequest) {
        self.unsaved.fetch_add(1, Ordering::Relaxed);
        if self.tx.send((window, req)).is_err() {
            self.unsaved.store(0, Ordering::Relaxed);
        }
    }

    pub fn wait_saved(&self, limit: Duration) {
        let end = Instant::now() + limit;
        while self.unsaved.load(Ordering::Acquire) > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn current(&self) -> Arc<Tags> {
        self.cell.get()
    }
}

pub fn search(t: &Tags, q: &Query, sort: SearchSort) -> Result<Vec<SearchRow>, String> {
    let mut wanted: FxHashMap<&str, u32> = FxHashMap::default();
    let mut names = Vec::new();
    q.visit_filters(&mut |f| {
        if let Filter::Tag(name) = f {
            names.push(name.clone());
        }
    });
    for name in &names {
        {
            let bits = match tags::find(&t.defs, name) {
                _ if name.is_empty() => u32::MAX,
                Some(k) => 1 << k,
                None => return Err(flit_core::tr!(S::ErrorsTagsNoTag, name = name)),
            };
            wanted.insert(name, bits);
        }
    }
    let mut rows: Vec<(Vec<u8>, Vec<u8>, SearchRow)> = Vec::new();
    for f in t.files.iter().filter(|f| f.present) {
        let (path, name) = (f.path.as_bytes(), f.path.file_name());
        let (lower_path, lower_name) = (lowercase(path), lowercase(name));
        let plain = Plain { name, lower_name: &lower_name, path, lower_path: &lower_path, size: f.meta.size, modified: f.meta.modified, dir: f.meta.attrs & flit_core::attr::DIR != 0 };
        let facts = flit_search::query::Facts { attrs: f.meta.attrs, created: f.meta.created, depth: Some(f.path.components().count() as u32), ..Default::default() };
        if q.matches_with(&plain, facts, &|n| wanted.get(n).is_some_and(|&b| f.mask & b != 0), &|_| false) {
            let dir = f.path.parent().map(|p| p.as_bytes().to_vec()).unwrap_or_default();
            rows.push((lower_name, lowercase(&dir), SearchRow { name: name.to_vec(), dir, meta: f.meta }));
        }
    }
    match sort.key {
        SearchKey::Name => rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1))),
        SearchKey::Folder => rows.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0))),
        SearchKey::Size => rows.sort_by(|a, b| a.2.meta.size.cmp(&b.2.meta.size).then_with(|| a.0.cmp(&b.0))),
        SearchKey::Modified => rows.sort_by(|a, b| a.2.meta.modified.cmp(&b.2.meta.modified).then_with(|| a.0.cmp(&b.0))),
    }
    if sort.descending {
        rows.reverse();
    }
    Ok(rows.into_iter().map(|r| r.2).collect())
}

#[cfg(test)]
#[path = "../test/tags.rs"]
mod tests;
