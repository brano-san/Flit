use flit_core::listing::ListingBuilder;
use flit_core::sort::CaseMode;
use flit_core::ui::{SearchKey, SearchRow, SearchSort};
use flit_core::{attr, FsPath};
use flit_platform::Fs;
use flit_search::index::{lowercase, lowercase_into};
use flit_search::query::{Facts, Filter, Plain, Query};
use std::cmp::Ordering;
use std::sync::Mutex;

pub type KeepGoing<'a> = &'a (dyn Fn() -> bool + Sync);
type FindTag<'a> = &'a (dyn Fn(&FsPath, &str) -> bool + Sync);

pub struct Hit {
    lower_name: Vec<u8>,
    lower_dir: Vec<u8>,
    pub row: SearchRow,
}

impl Hit {
    pub fn new(row: SearchRow) -> Self {
        Self { lower_name: lowercase(&row.name), lower_dir: lowercase(&row.dir), row }
    }

    pub fn within(&self, lower_folder: &[u8]) -> bool {
        let d = &self.lower_dir;
        d.starts_with(lower_folder) && (d.len() == lower_folder.len() || lower_folder.ends_with(b"\\") || lower_folder.ends_with(b"/") || matches!(d[lower_folder.len()], b'\\' | b'/'))
    }
}

#[derive(Default)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub folders: u64,
    pub done: bool,
    pub error: Option<String>,
}

fn compare(a: &Hit, b: &Hit, key: SearchKey) -> Ordering {
    let by_name = || a.lower_name.cmp(&b.lower_name).then_with(|| a.lower_dir.cmp(&b.lower_dir));
    match key {
        SearchKey::Name => by_name(),
        SearchKey::Folder => a.lower_dir.cmp(&b.lower_dir).then_with(|| a.lower_name.cmp(&b.lower_name)),
        SearchKey::Size => a.row.meta.size.cmp(&b.row.meta.size).then_with(by_name),
        SearchKey::Modified => a.row.meta.modified.cmp(&b.row.meta.modified).then_with(by_name),
    }
}

pub fn sort(hits: &mut [Hit], s: SearchSort) {
    if s.descending {
        hits.sort_by(|a, b| compare(b, a, s.key));
    } else {
        hits.sort_by(|a, b| compare(a, b, s.key));
    }
}

pub fn groups(hits: &[Hit]) -> Vec<u64> {
    if hits.is_empty() {
        return Vec::new();
    }
    let mut starts = vec![0];
    starts.extend(hits.windows(2).enumerate().filter(|(_, w)| w[0].lower_dir != w[1].lower_dir).map(|(k, _)| k as u64 + 1));
    starts
}

fn visit<F: Fs>(fs: &F, dir: &FsPath, query: &Query, keep_going: KeepGoing<'_>, found: &Mutex<Found>, find_tag: FindTag<'_>) -> Vec<FsPath> {
    if query.paths.excludes_branch(dir.as_bytes()) {
        return Vec::new();
    }
    let mut on_batch = |_: &ListingBuilder<'_>| keep_going();
    let mut b = ListingBuilder::entries_only(CaseMode::Insensitive, &mut on_batch);
    let read = fs.read_dir(dir, &mut b);
    let l = std::mem::take(&mut b.listing);
    drop(b);
    if read.is_err() || !keep_going() {
        return Vec::new();
    }
    let needs_path = query.needs_path();
    let needs_children = query.uses(&|f| matches!(f, Filter::Children(..)));
    let depth = dir.components().count() as u32 + 1;
    let needs_metadata = query.has_metadata();
    let (mut subdirs, mut hits) = (Vec::new(), Vec::new());
    let mut lower_name = Vec::new();
    let mut lower_path = Vec::new();
    let lower_dir = std::cell::OnceCell::new();
    for i in 0..l.len() as u32 {
        if needs_metadata && !keep_going() {
            break;
        }
        let e = &l.entries[i as usize];
        let name = l.name(i);
        let item = std::cell::OnceCell::new();
        let path = || item.get_or_init(|| dir.join(name));
        lower_name.clear();
        lowercase_into(name, &mut lower_name);
        let full = if needs_path { path().as_bytes() } else { &[] };
        lower_path.clear();
        lowercase_into(full, &mut lower_path);
        let plain = Plain { name, lower_name: &lower_name, path: full, lower_path: &lower_path, size: e.size, modified: e.modified, dir: e.is_dir() };
        let children = if needs_children && e.is_dir() && e.attrs & attr::LINK == 0 && keep_going() {
            let mut b = ListingBuilder::entries_only(CaseMode::Insensitive, &mut on_batch);
            fs.read_dir(path(), &mut b).ok().map(|_| b.listing.len() as u32)
        } else {
            None
        };
        let facts = Facts { attrs: e.attrs, created: e.created, accessed: e.accessed, children, depth: Some(depth) };
        let metadata = std::cell::OnceCell::new();
        if query.matches_with(&plain, facts, &|tag| find_tag(path(), tag), &|filter| !e.is_dir() && metadata.get_or_init(|| crate::portable_meta::read(path()).ok()).as_ref().is_some_and(|data| filter.matches_metadata(data))) {
            let row = SearchRow { name: name.to_vec(), dir: dir.as_bytes().to_vec(), meta: e.meta() };
            hits.push(Hit { lower_name: lower_name.clone(), lower_dir: lower_dir.get_or_init(|| lowercase(dir.as_bytes())).clone(), row });
        }
        if e.is_dir() && e.attrs & attr::LINK == 0 {
            subdirs.push(item.into_inner().unwrap_or_else(|| dir.join(name)));
        }
    }
    let mut f = found.lock().unwrap_or_else(|e| e.into_inner());
    f.hits.append(&mut hits);
    f.folders += 1;
    subdirs
}

fn spawn<'s, F: Fs>(s: &rayon::Scope<'s>, fs: &'s F, dir: FsPath, query: &'s Query, keep_going: KeepGoing<'s>, found: &'s Mutex<Found>, find_tag: FindTag<'s>) {
    s.spawn(move |s| {
        for sub in visit(fs, &dir, query, keep_going, found, find_tag) {
            spawn(s, fs, sub, query, keep_going, found, find_tag);
        }
    });
}

pub fn walk<F: Fs>(fs: &F, root: &FsPath, query: &Query, keep_going: KeepGoing<'_>, found: &Mutex<Found>) {
    walk_with_tags(fs, root, query, keep_going, found, &|_, _| false);
}

pub fn walk_with_tags<F: Fs>(fs: &F, root: &FsPath, query: &Query, keep_going: KeepGoing<'_>, found: &Mutex<Found>, find_tag: FindTag<'_>) {
    if fs.seek_penalty(root) == Some(true) {
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop().filter(|_| keep_going()) {
            stack.extend(visit(fs, &dir, query, keep_going, found, find_tag));
        }
    } else {
        rayon::scope(|s| spawn(s, fs, root.clone(), query, keep_going, found, find_tag));
    }
}

#[cfg(test)]
#[path = "../test/find.rs"]
pub(crate) mod tests;
