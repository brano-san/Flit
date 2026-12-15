use super::{FolderView, ViewMode};
use crate::path::PathKind;
use crate::hash::{FxHashMap, FxHasher};
use crate::location::Location;
use std::hash::Hasher;
use std::sync::{Arc, Mutex, MutexGuard};

pub(super) const FOLDER_VIEWS_CAP: usize = 4096;

#[derive(Default)]
struct Lru {
    map: FxHashMap<u64, (u64, FolderView)>,
    deep: Vec<u64>,
    clock: u64,
}

impl Lru {
    fn get(&mut self, key: u64) -> Option<FolderView> {
        self.clock += 1;
        let now = self.clock;
        self.map.get_mut(&key).map(|e| {
            e.0 = now;
            e.1
        })
    }

    fn put(&mut self, key: u64, v: FolderView) {
        self.clock += 1;
        let now = self.clock;
        self.map.insert(key, (now, v));
        if self.map.len() > FOLDER_VIEWS_CAP {
            let mut stamps: Vec<u64> = self.map.values().map(|e| e.0).collect();
            let cut = stamps.len() - FOLDER_VIEWS_CAP * 3 / 4;
            let keep = *stamps.select_nth_unstable(cut).1;
            self.map.retain(|_, e| e.0 >= keep);
            self.deep.retain(|k| self.map.contains_key(k));
        }
    }

    fn owner(&self, keys: &[u64]) -> Option<u64> {
        let (first, rest) = keys.split_first()?;
        if self.map.contains_key(first) {
            return Some(*first);
        }
        rest.iter().copied().find(|k| self.deep.contains(k) && self.map.contains_key(k))
    }
}

#[derive(Clone, Default)]
pub struct FolderViews(Arc<Mutex<Lru>>);

impl FolderViews {
    fn lock(&self) -> MutexGuard<'_, Lru> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, key: u64) -> Option<FolderView> {
        self.lock().get(key)
    }

    pub fn put(&self, key: u64, view: FolderView) {
        self.lock().put(key, view);
    }

    pub fn mode(&self, key: u64) -> ViewMode {
        let l = self.lock();
        match (l.map.contains_key(&key), l.deep.contains(&key)) {
            (false, _) => ViewMode::None,
            (true, false) => ViewMode::Folder,
            (true, true) => ViewMode::Subfolders,
        }
    }

    pub fn set_mode(&self, key: u64, mode: ViewMode, view: FolderView) {
        let mut l = self.lock();
        l.deep.retain(|&k| k != key);
        if mode == ViewMode::None {
            l.map.remove(&key);
            return;
        }
        if !l.map.contains_key(&key) {
            l.put(key, view);
        }
        if mode == ViewMode::Subfolders {
            l.deep.push(key);
        }
    }

    pub fn owner(&self, keys: &[u64]) -> Option<u64> {
        self.lock().owner(keys)
    }

    pub(super) fn has_view(&self, loc: &Location) -> bool {
        self.owner(&lineage(loc)).is_some()
    }

    pub(super) fn resolve(&self, loc: &Location) -> Option<FolderView> {
        let keys = lineage(loc);
        let mut l = self.lock();
        let key = l.owner(&keys)?;
        l.get(key)
    }

    pub(super) fn remember(&self, loc: &Location, view: FolderView) -> bool {
        let keys = lineage(loc);
        let mut l = self.lock();
        let key = match l.owner(&keys) {
            Some(key) => key,
            None if matches!(loc.path().kind(), PathKind::RecycleBin | PathKind::Computer | PathKind::Home) => keys[0],
            None => return false,
        };
        l.put(key, view);
        true
    }

    pub fn deep_keys(&self) -> Vec<u64> {
        self.lock().deep.clone()
    }

    pub fn set_deep(&self, keys: Vec<u64>) {
        let mut l = self.lock();
        let Lru { map, deep, .. } = &mut *l;
        *deep = keys.into_iter().filter(|k| map.contains_key(k)).collect();
    }

    pub fn clear(&self) {
        let mut l = self.lock();
        l.map.clear();
        l.deep.clear();
    }

    pub fn len(&self) -> usize {
        self.lock().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn entries(&self) -> Vec<(u64, FolderView)> {
        let mut v: Vec<_> = self.lock().map.iter().map(|(&k, &(at, f))| (at, k, f)).collect();
        v.sort_unstable_by_key(|e| e.0);
        v.into_iter().map(|(_, k, f)| (k, f)).collect()
    }

    pub fn from_entries(entries: Vec<(u64, FolderView)>) -> Self {
        let mut l = Lru::default();
        let skip = entries.len().saturating_sub(FOLDER_VIEWS_CAP);
        for (k, f) in entries.into_iter().skip(skip) {
            l.put(k, f.sanitized());
        }
        Self(Arc::new(Mutex::new(l)))
    }
}

impl PartialEq for FolderViews {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0) || self.entries() == o.entries()
    }
}

impl std::fmt::Debug for FolderViews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FolderViews({})", self.len())
    }
}

fn lineage(loc: &Location) -> Vec<u64> {
    std::iter::successors(Some(loc.clone()), Location::parent).map(|l| folder_key(&l)).collect()
}

pub fn folder_key(loc: &Location) -> u64 {
    let mut h = FxHasher::default();
    match loc {
        Location::Local(p) if !p.case_sensitive() => p.as_bytes().iter().for_each(|b| h.write_u8(b.to_ascii_lowercase())),
        _ => loc.to_bytes().iter().for_each(|&b| h.write_u8(b)),
    }
    h.finish()
}
