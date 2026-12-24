use flit_core::attr;
use flit_core::hash::{self, FxHashMap};
use flit_core::name;
use hashbrown::hash_table::Entry;
use hashbrown::HashTable;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Copy)]
pub struct IndexRecord<'a> {
    pub id: u64,
    pub parent: u64,
    pub name: &'a [u8],
    pub size: u64,
    pub modified: i64,
    pub attrs: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub journal: u64,
    pub next: i64,
}

pub trait IndexSink {
    fn upsert(&mut self, record: &IndexRecord<'_>);
    fn remove(&mut self, id: u64);
    fn knows(&self, id: u64) -> bool;
    fn progress(&mut self, _done: u64, _total: u64) {}
    fn cancelled(&self) -> bool {
        false
    }
}

pub const NONE: u32 = u32::MAX;
pub const ROOT: u32 = 1 << 30;
pub const KEPT_ATTRS: u32 = attr::DIR | attr::HIDDEN | attr::SYSTEM | attr::READONLY | attr::LINK;
const _: () = assert!(KEPT_ATTRS < 1 << 6);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexAttrs(u8);

impl IndexAttrs {
    const ROOT_BIT: u8 = 1 << 6;
    const DELETED_BIT: u8 = 1 << 7;

    pub fn new(attrs: u32, root: bool) -> Self {
        Self((attrs & KEPT_ATTRS) as u8 | if root { Self::ROOT_BIT } else { 0 })
    }

    #[inline]
    pub fn bits(self) -> u32 {
        let kept = u32::from(self.0) & KEPT_ATTRS;
        let root = if self.0 & Self::ROOT_BIT != 0 { ROOT } else { 0 };
        let deleted = if self.0 & Self::DELETED_BIT != 0 { attr::DELETED } else { 0 };
        kept | root | deleted
    }

    fn set_deleted(&mut self, deleted: bool) {
        self.0 = (self.0 & !Self::DELETED_BIT) | if deleted { Self::DELETED_BIT } else { 0 };
    }
}

pub const MAX_DEPTH: usize = 1024;
pub const FRESH_CHUNK: usize = 1 << 14;
const MAX_NAME: usize = u16::MAX as usize;
pub(crate) const SAME: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Order {
    Name = 0,
    Path = 1,
    Size = 2,
    Modified = 3,
}

pub fn lowercase_into(s: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < s.len() {
        let b = s[i];
        if b < 0x80 {
            out.push(b.to_ascii_lowercase());
            i += 1;
            continue;
        }
        let (cp, n) = name::decode(&s[i..]);
        match char::from_u32(cp).filter(|_| !(cp == 0xFFFD && n == 1)) {
            Some(c) => c.to_lowercase().for_each(|l| name::push_cp(out, l as u32)),
            None => out.extend_from_slice(&s[i..i + n]),
        }
        i += n;
    }
}

pub(crate) fn fold_name<'n>(name: &'n [u8], scratch: &mut Vec<u8>) -> (&'n [u8], usize, bool) {
    let name = &name[..name.len().min(MAX_NAME)];
    scratch.clear();
    lowercase_into(name, scratch);
    let len = scratch.len().min(MAX_NAME);
    (name, len, scratch[..len] == *name)
}

pub struct FreshColumns {
    pub ids: Vec<u64>,
    pub parents: Vec<u64>,
    pub sizes: Vec<u64>,
    pub modified: Vec<i64>,
    pub attrs: Vec<IndexAttrs>,
}

fn room<T>(settled: bool, v: &mut Vec<T>, extra: usize) {
    if settled && v.capacity() - v.len() < extra {
        v.reserve_exact(extra.max(v.len() / 16));
    }
}

fn store_name(name: &[u8], lower: &mut Vec<u8>, names: &mut Vec<u8>, settled: bool) -> (u32, u16, u32, u16) {
    let name = &name[..name.len().min(MAX_NAME)];
    let at = lower.len();
    room(settled, lower, 2 * name.len() + 1);
    lowercase_into(name, lower);
    let len = (lower.len() - at).min(MAX_NAME);
    lower.truncate(at + len);
    let off = if lower[at..] == *name {
        SAME
    } else {
        room(settled, names, name.len());
        names.extend_from_slice(name);
        (names.len() - name.len()) as u32
    };
    lower.push(0);
    (off, name.len() as u16, at as u32, len as u16)
}

pub fn lowercase(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    lowercase_into(s, &mut out);
    out
}

pub struct Segments<'a> {
    pub starts: &'a [u32],
    pub prefix: usize,
    pub tail: &'a [u32],
}

impl Segments<'_> {
    pub fn entry(&self, s: usize) -> u32 {
        if s < self.prefix {
            s as u32
        } else {
            self.tail[s - self.prefix]
        }
    }
}

#[derive(Default, Clone)]
pub struct VolumeIndex {
    pub id: String,
    pub root: Vec<u8>,
    pub root_lower: Vec<u8>,
    pub sep: u8,
    pub epoch: u64,
    snapshot_revision: OnceLock<Arc<()>>,
    pub ids: Vec<u64>,
    pub parents: Vec<u32>,
    pub names: Vec<u8>,
    pub name_off: Vec<u32>,
    pub name_len: Vec<u16>,
    pub lower: Vec<u8>,
    pub lower_off: Vec<u32>,
    pub lower_len: Vec<u16>,
    pub seg_start: Vec<u32>,
    pub seg_entry: Vec<u32>,
    seg_prefix: usize,
    pub sizes: Vec<u64>,
    pub modified: Vec<i64>,
    pub attrs: Vec<IndexAttrs>,
    pub perms: [Vec<u32>; 4],
    pub ranks: [Vec<u32>; 4],
    by_id: HashTable<u32>,
    orphan_parents: FxHashMap<u32, u64>,
    built: u8,
    removed_now: FxHashMap<u64, u32>,
    orphans: Vec<u32>,
    changed: Vec<u32>,
    changed_bits: Vec<u64>,
    dead_bytes: usize,
    removed_dirs: usize,
    live: usize,
    settled: bool,
    hierarchy_changed: bool,
    child_counts: Arc<ChildCounts>,
}

#[derive(Default)]
struct ChildCounts {
    values: Mutex<Option<Arc<Vec<u32>>>>,
}

impl VolumeIndex {
    pub fn new(id: &str, root: &[u8], sep: u8) -> Self {
        Self { id: id.to_owned(), root: root.to_vec(), root_lower: lowercase(root), sep, ..Default::default() }
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn live(&self) -> usize {
        self.live
    }

    pub fn pending(&self) -> usize {
        self.changed.len()
    }

    pub(crate) fn snapshot_revision(&self) -> &Arc<()> {
        self.snapshot_revision.get_or_init(Arc::default)
    }

    pub fn segments(&self) -> Segments<'_> {
        if self.seg_start.is_empty() {
            Segments { starts: &self.lower_off, prefix: self.lower_off.len(), tail: &[] }
        } else {
            Segments { starts: &self.seg_start, prefix: self.seg_prefix, tail: &self.seg_entry }
        }
    }

    pub fn lookup(&self, id: u64) -> Option<u32> {
        self.by_id.find(hash::hash(&id), |&i| self.ids[i as usize] == id).copied()
    }

    fn index_id(&mut self, i: u32) {
        let ids = &self.ids;
        self.by_id.insert_unique(hash::hash(&ids[i as usize]), i, |&j| hash::hash(&ids[j as usize]));
    }

    fn unindex_id(&mut self, id: u64) -> Option<u32> {
        let ids = &self.ids;
        self.by_id.find_entry(hash::hash(&id), |&i| ids[i as usize] == id).ok().map(|e| e.remove().0)
    }

    pub fn parent_id(&self, i: u32) -> u64 {
        let k = i as usize;
        match self.parents[k] {
            _ if self.attrs[k].bits() & ROOT != 0 => self.ids[k],
            NONE => self.orphan_parents.get(&i).copied().unwrap_or(self.ids[k]),
            p => self.ids[p as usize],
        }
    }

    pub(crate) fn anchored(&self, i: u32) -> bool {
        if self.orphan_parents.is_empty() {
            return true;
        }
        let mut cur = i;
        for _ in 0..=MAX_DEPTH {
            match self.parents[cur as usize] {
                _ if self.attrs[cur as usize].bits() & ROOT != 0 => return true,
                NONE => return !self.orphan_parents.contains_key(&cur),
                p => cur = p,
            }
        }
        false
    }

    pub(crate) fn record(&self, i: u32) -> IndexRecord<'_> {
        let k = i as usize;
        IndexRecord { id: self.ids[k], parent: self.parent_id(i), name: self.name(i), size: self.sizes[k], modified: self.modified[k], attrs: self.attrs[k].bits() & KEPT_ATTRS }
    }

    pub fn has_order(&self, order: Order) -> bool {
        order == Order::Name || self.built & (1 << order as u8) != 0
    }

    pub fn build_order(&mut self, order: Order) {
        if self.has_order(order) {
            return;
        }
        self.commit();
        self.built |= 1 << order as u8;
        self.perms[order as usize] = match order {
            Order::Path => self.path_perm(&self.perms[Order::Name as usize]),
            _ => {
                let mut all: Vec<u32> = (0..self.len() as u32).filter(|&i| self.listed(i)).collect();
                all.par_sort_unstable_by_key(|&i| self.key(order, i));
                all
            }
        };
        self.rank_of(order);
    }

    pub fn reserve(&mut self, records: usize, name_bytes: usize) {
        let ids = &self.ids;
        self.by_id.reserve(records, |&j| hash::hash(&ids[j as usize]));
        self.ids.reserve(records);
        self.parents.reserve(records);
        self.name_off.reserve(records);
        self.name_len.reserve(records);
        self.lower.reserve(name_bytes + records);
        self.lower_off.reserve(records);
        self.lower_len.reserve(records);
        self.sizes.reserve(records);
        self.modified.reserve(records);
        self.attrs.reserve(records);
        self.changed.reserve(records);
    }

    pub fn shrink(&mut self) {
        self.settled = true;
        let ids = &self.ids;
        self.by_id.shrink_to_fit(|&j| hash::hash(&ids[j as usize]));
        self.ids.shrink_to_fit();
        self.parents.shrink_to_fit();
        self.names.shrink_to_fit();
        self.name_off.shrink_to_fit();
        self.name_len.shrink_to_fit();
        self.lower.shrink_to_fit();
        self.lower_off.shrink_to_fit();
        self.lower_len.shrink_to_fit();
        self.seg_start.shrink_to_fit();
        self.seg_entry.shrink_to_fit();
        self.sizes.shrink_to_fit();
        self.modified.shrink_to_fit();
        self.attrs.shrink_to_fit();
        self.perms.iter_mut().chain(self.ranks.iter_mut()).for_each(Vec::shrink_to_fit);
        self.orphan_parents.shrink_to_fit();
        self.changed.shrink_to_fit();
    }

    #[inline]
    pub fn listed(&self, i: u32) -> bool {
        self.attrs[i as usize].bits() & (attr::DELETED | ROOT) == 0
    }

    #[inline]
    pub fn is_dir(&self, i: u32) -> bool {
        self.attrs[i as usize].bits() & attr::DIR != 0
    }

    #[inline]
    pub fn name(&self, i: u32) -> &[u8] {
        let l = self.name_len[i as usize] as usize;
        match self.name_off[i as usize] {
            SAME => {
                let o = self.lower_off[i as usize] as usize;
                &self.lower[o..o + l]
            }
            o => &self.names[o as usize..o as usize + l],
        }
    }

    #[inline]
    pub fn lower_name(&self, i: u32) -> &[u8] {
        let (o, l) = (self.lower_off[i as usize] as usize, self.lower_len[i as usize] as usize);
        &self.lower[o..o + l]
    }

    #[inline]
    pub fn ext(&self, i: u32) -> &[u8] {
        let n = self.lower_name(i);
        match memchr::memrchr(b'.', n) {
            Some(p) if p + 1 < n.len() && !self.is_dir(i) => &n[p + 1..],
            _ => &[],
        }
    }

    pub fn path_into(&self, i: u32, lower: bool, chain: &mut Vec<u32>, out: &mut Vec<u8>) {
        self.path_tail_into(i, lower, usize::MAX, chain, out);
    }

    pub fn path_tail_into(&self, i: u32, lower: bool, at_least: usize, chain: &mut Vec<u32>, out: &mut Vec<u8>) {
        chain.clear();
        let mut cur = i;
        let mut got = 0;
        let mut whole = true;
        while chain.len() < MAX_DEPTH {
            if chain.contains(&cur) {
                chain.clear();
                out.clear();
                return;
            }
            if self.attrs[cur as usize].bits() & ROOT != 0 {
                break;
            }
            chain.push(cur);
            got += 1 + if lower { self.lower_len[cur as usize] } else { self.name_len[cur as usize] } as usize;
            let p = self.parents[cur as usize];
            if p == NONE {
                break;
            }
            if got >= at_least {
                whole = false;
                break;
            }
            cur = p;
        }
        let root = if lower { &self.root_lower } else { &self.root };
        if whole {
            out.reserve(root.len() + got);
            out.extend_from_slice(root);
        } else {
            out.reserve(got);
        }
        for &c in chain.iter().rev() {
            if out.last() != Some(&self.sep) {
                out.push(self.sep);
            }
            out.extend_from_slice(if lower { self.lower_name(c) } else { self.name(c) });
        }
    }

    pub fn dir_into(&self, i: u32, chain: &mut Vec<u32>, out: &mut Vec<u8>) {
        self.parent_path_into(self.parents[i as usize], chain, out);
    }

    pub(crate) fn parent_path_into(&self, parent: u32, chain: &mut Vec<u32>, out: &mut Vec<u8>) {
        match parent {
            NONE => out.extend_from_slice(&self.root),
            p => self.path_into(p, false, chain, out),
        }
    }

    pub(crate) fn child_counts(&self, cancel: crate::engine::Cancel<'_>) -> Option<Arc<Vec<u32>>> {
        if self.hierarchy_changed {
            return self.count_children(cancel);
        }
        let mut cache = self.child_counts.values.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(counts) = cache.as_ref() {
            return Some(counts.clone());
        }
        Some(cache.insert(self.count_children(cancel)?).clone())
    }

    fn count_children(&self, cancel: crate::engine::Cancel<'_>) -> Option<Arc<Vec<u32>>> {
        if cancel() {
            return None;
        }
        let mut counts = vec![0u32; self.len()];
        for (i, &parent) in self.parents.iter().enumerate() {
            if i.is_multiple_of(4096) && cancel() {
                return None;
            }
            if self.listed(i as u32) {
                if let Some(n) = counts.get_mut(parent as usize) {
                    *n = n.saturating_add(1);
                }
            }
        }
        Some(Arc::new(counts))
    }

    fn touch(&mut self, i: u32) {
        self.snapshot_revision.take();
        let (w, b) = (i as usize / 64, i as usize % 64);
        if self.changed_bits.len() <= w {
            self.changed_bits.resize(w + 1, 0);
        }
        if self.changed_bits[w] & (1 << b) == 0 {
            self.changed_bits[w] |= 1 << b;
            self.changed.push(i);
        }
    }

    fn make_room(&mut self) {
        let s = self.settled;
        room(s, &mut self.ids, 1);
        room(s, &mut self.parents, 1);
        room(s, &mut self.name_off, 1);
        room(s, &mut self.name_len, 1);
        room(s, &mut self.lower_off, 1);
        room(s, &mut self.lower_len, 1);
        room(s, &mut self.sizes, 1);
        room(s, &mut self.modified, 1);
        room(s, &mut self.attrs, 1);
    }

    fn put_name(&mut self, i: usize, name: &[u8], appended: bool) {
        let implicit = self.seg_start.is_empty();
        if implicit && !appended {
            let mut starts = Vec::with_capacity(self.lower_off.len() + self.lower_off.len() / 16 + 1);
            starts.extend_from_slice(&self.lower_off);
            self.seg_start = starts;
            self.seg_prefix = self.seg_start.len();
        }
        let stored = store_name(name, &mut self.lower, &mut self.names, self.settled);
        (self.name_off[i], self.name_len[i], self.lower_off[i], self.lower_len[i]) = stored;
        if !(implicit && appended) {
            room(self.settled, &mut self.seg_start, 1);
            room(self.settled, &mut self.seg_entry, 1);
            self.seg_start.push(stored.2);
            self.seg_entry.push(i as u32);
        }
    }

    pub fn adopt_fresh(&mut self, cols: FreshColumns) -> Result<(), FreshColumns> {
        let n = cols.ids.len();
        let consistent = [cols.parents.len(), cols.sizes.len(), cols.modified.len(), cols.attrs.len(), self.name_off.len(), self.name_len.len(), self.lower_off.len(), self.lower_len.len()].iter().all(|&l| l == n);
        if !self.is_empty() || n >= NONE as usize || !consistent {
            return Err(cols);
        }
        let ids = &cols.ids;
        let mut by_id: HashTable<u32> = HashTable::with_capacity(n);
        let mut unique = true;
        for (i, &id) in ids.iter().enumerate() {
            match by_id.entry(hash::hash(&id), |&j| ids[j as usize] == id, |&j| hash::hash(&ids[j as usize])) {
                Entry::Occupied(_) => {
                    unique = false;
                    break;
                }
                Entry::Vacant(e) => {
                    e.insert(i as u32);
                }
            }
        }
        if !unique {
            return Err(cols);
        }
        self.snapshot_revision.take();
        let FreshColumns { ids, parents: parent_ids, sizes, modified, mut attrs } = cols;
        let rooted = |i: usize| parent_ids[i] == ids[i];
        let lookup = |id: u64| by_id.find(hash::hash(&id), |&j| ids[j as usize] == id).copied();
        self.parents = (0..n).into_par_iter().map(|i| if rooted(i) { NONE } else { lookup(parent_ids[i]).unwrap_or(NONE) }).collect();
        attrs.par_iter_mut().enumerate().for_each(|(i, a)| *a = IndexAttrs::new(a.bits() & KEPT_ATTRS, rooted(i)));
        self.attrs = attrs;
        self.seg_start = Vec::new();
        self.seg_entry = Vec::new();
        self.seg_prefix = 0;
        for (i, &pid) in parent_ids.iter().enumerate() {
            if self.parents[i] == NONE && !rooted(i) {
                self.orphan_parents.insert(i as u32, pid);
                self.orphans.push(i as u32);
            }
        }
        drop(parent_ids);
        self.ids = ids;
        self.sizes = sizes;
        self.modified = modified;
        self.by_id = by_id;
        self.live = self.attrs.iter().filter(|a| a.bits() & ROOT == 0).count();
        self.hierarchy_changed = n != 0;
        self.changed = (0..n as u32).collect();
        self.changed_bits = vec![u64::MAX; n / 64];
        if !n.is_multiple_of(64) {
            self.changed_bits.push((1 << (n % 64)) - 1);
        }
        Ok(())
    }

    fn resolve(&mut self, i: u32, pid: u64) {
        let k = i as usize;
        if self.attrs[k].bits() & ROOT != 0 {
            self.parents[k] = NONE;
            self.orphan_parents.remove(&i);
            return;
        }
        match self.lookup(pid) {
            Some(p) => {
                self.parents[k] = p;
                self.orphan_parents.remove(&i);
            }
            None => {
                self.parents[k] = NONE;
                self.orphan_parents.insert(i, pid);
                self.orphans.push(i);
            }
        }
    }

    fn revive(&mut self, id: u64) -> Option<u32> {
        let i = self.removed_now.remove(&id)?;
        self.attrs[i as usize].set_deleted(false);
        self.dead_bytes -= self.lower_len[i as usize] as usize + 1;
        self.removed_dirs -= self.is_dir(i) as usize;
        self.index_id(i);
        self.live += (self.attrs[i as usize].bits() & ROOT == 0) as usize;
        Some(i)
    }

    fn remove_entry(&mut self, id: u64) -> Option<u32> {
        let i = self.unindex_id(id)?;
        self.orphan_parents.remove(&i);
        let k = i as usize;
        self.attrs[k].set_deleted(true);
        self.dead_bytes += self.lower_len[k] as usize + 1;
        self.removed_dirs += self.is_dir(i) as usize;
        self.live -= (self.attrs[k].bits() & ROOT == 0) as usize;
        self.hierarchy_changed = true;
        self.touch(i);
        Some(i)
    }

    fn resolve_orphans(&mut self) {
        let orphans = std::mem::take(&mut self.orphans);
        for i in orphans {
            let Some(&pid) = self.orphan_parents.get(&i) else { continue };
            if self.attrs[i as usize].bits() & attr::DELETED == 0 && self.parents[i as usize] == NONE {
                self.resolve(i, pid);
                if self.parents[i as usize] != NONE {
                    self.hierarchy_changed = true;
                    self.touch(i);
                }
            }
        }
    }

    fn cascade(&mut self) {
        const UNKNOWN: u8 = 0;
        const ALIVE: u8 = 1;
        const DEAD: u8 = 2;
        let n = self.len();
        let mut state = vec![UNKNOWN; n];
        let mut chain = Vec::new();
        for i in 0..n {
            if state[i] != UNKNOWN {
                continue;
            }
            chain.clear();
            let mut cur = i as u32;
            let verdict = loop {
                let c = cur as usize;
                if state[c] != UNKNOWN {
                    break state[c];
                }
                if self.attrs[c].bits() & attr::DELETED != 0 {
                    state[c] = DEAD;
                    break DEAD;
                }
                chain.push(cur);
                let p = self.parents[c];
                if p == NONE || self.attrs[c].bits() & ROOT != 0 || chain.len() > MAX_DEPTH {
                    break ALIVE;
                }
                cur = p;
            };
            for &c in &chain {
                state[c as usize] = verdict;
            }
        }
        for i in 0..n as u32 {
            if state[i as usize] == DEAD && self.attrs[i as usize].bits() & attr::DELETED == 0 {
                let id = self.ids[i as usize];
                self.remove_entry(id);
            }
        }
    }

    fn compact(&mut self) {
        let n = self.len();
        let (names, lower) = (std::mem::take(&mut self.names), std::mem::take(&mut self.lower));
        self.seg_start = Vec::new();
        self.seg_entry = Vec::new();
        self.seg_prefix = 0;
        self.lower = Vec::with_capacity(lower.len() - self.dead_bytes);
        let kept_names: usize = (0..n).filter(|&i| self.name_off[i] != SAME && self.attrs[i].bits() & attr::DELETED == 0).map(|i| self.name_len[i] as usize).sum();
        self.names = Vec::with_capacity(kept_names);
        for i in 0..n {
            if self.attrs[i].bits() & attr::DELETED != 0 {
                self.name_off[i] = 0;
                self.name_len[i] = 0;
                self.lower_off[i] = self.lower.len() as u32;
                self.lower_len[i] = 0;
                continue;
            }
            if self.name_off[i] != SAME {
                let o = self.name_off[i] as usize;
                self.name_off[i] = self.names.len() as u32;
                self.names.extend_from_slice(&names[o..o + self.name_len[i] as usize]);
            }
            let (o, l) = (self.lower_off[i] as usize, self.lower_len[i] as usize);
            self.lower_off[i] = self.lower.len() as u32;
            self.lower.extend_from_slice(&lower[o..o + l]);
            self.lower.push(0);
        }
        self.dead_bytes = 0;
        self.epoch += 1;
    }

    pub fn cmp_name(&self, a: u32, b: u32) -> Ordering {
        self.lower_name(a).cmp(self.lower_name(b)).then_with(|| self.name(a).cmp(self.name(b))).then(a.cmp(&b))
    }

    fn sort_by_name(&self, fresh: &mut Vec<u32>) {
        const KEYED: usize = if cfg!(test) { 16 } else { 1 << 20 };
        if fresh.len() < KEYED.min(4096) {
            return fresh.sort_unstable_by(|&a, &b| self.cmp_name(a, b));
        }
        if fresh.par_windows(2).all(|w| self.cmp_name(w[0], w[1]) == Ordering::Less) {
            return;
        }
        if fresh.len() < KEYED {
            return fresh.par_sort_unstable_by(|&a, &b| self.cmp_name(a, b));
        }
        let mut keyed: Vec<_> = fresh.par_iter().map(|&i| self.name_prefix(i)).collect();
        *fresh = Vec::new();
        keyed.par_sort_unstable_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| self.cmp_name(a.2, b.2)));
        *fresh = keyed.par_iter().map(|k| k.2).collect();
    }

    fn name_prefix(&self, i: u32) -> (u64, u32, u32) {
        let name = self.lower_name(i);
        let mut head = [0; 8];
        let mut tail = [0; 4];
        if let Some((first, rest)) = name.split_first_chunk() {
            head = *first;
            let n = rest.len().min(tail.len());
            tail[..n].copy_from_slice(&rest[..n]);
        } else {
            head[..name.len()].copy_from_slice(name);
        }
        (u64::from_be_bytes(head), u32::from_be_bytes(tail), i)
    }

    fn key(&self, order: Order, i: u32) -> (i64, u32) {
        let rank = self.ranks[Order::Name as usize][i as usize];
        match order {
            Order::Size => (self.sizes[i as usize] as i64 ^ i64::MIN, rank),
            _ => (self.modified[i as usize], rank),
        }
    }

    fn repair_order(&mut self, order: Order) -> bool {
        let o = order as usize;
        for &i in &self.changed {
            let Some(&rank) = self.ranks[o].get(i as usize) else { return false };
            if !self.listed(i) {
                if rank != NONE {
                    return false;
                }
                continue;
            }
            if rank == NONE {
                return false;
            }
            let perm = &self.perms[o];
            let p = rank as usize;
            let left = if p > 0 && self.before(order, i, perm[p - 1]) {
                p - 1
            } else if p + 1 < perm.len() && self.before(order, perm[p + 1], i) {
                p
            } else {
                continue;
            };
            let (a, b) = (perm[left], perm[left + 1]);
            if order == Order::Name || (left > 0 && !self.before(order, perm[left - 1], b)) || (left + 2 < perm.len() && !self.before(order, a, perm[left + 2])) {
                return false;
            }
            self.perms[o].swap(left, left + 1);
            self.ranks[o].swap(a as usize, b as usize);
        }
        true
    }

    fn merge_into(&mut self, order: Order, fresh: &[u32]) -> std::ops::Range<usize> {
        let o = order as usize;
        let mut perm = std::mem::take(&mut self.perms[o]);
        let ranks = &mut self.ranks[o];
        let mut dropped = Vec::new();
        for &i in &self.changed {
            if let Some(r) = ranks.get_mut(i as usize).filter(|r| **r != NONE) {
                dropped.push(*r);
                *r = NONE;
            }
        }
        if dropped.len() == perm.len() {
            room(self.settled, &mut perm, fresh.len().saturating_sub(dropped.len()));
            perm.clear();
            perm.extend_from_slice(fresh);
            self.perms[o] = perm;
            return 0..fresh.len();
        }
        dropped.sort_unstable();
        let mut limit = perm.len();
        if dropped.len() == fresh.len() {
            if let (Some(&last), Some(&j)) = (dropped.last(), fresh.last()) {
                let tail = last as usize + 1;
                limit = tail + perm[tail..].partition_point(|&i| self.before(order, i, j));
            }
        }
        let first_dropped = dropped.first().copied().unwrap_or(NONE) as usize;
        let mut kept = first_dropped.min(limit);
        for (k, &d) in dropped.iter().enumerate() {
            let d = d as usize;
            let end = dropped.get(k + 1).map_or(limit, |&i| i as usize);
            perm.copy_within(d + 1..end, kept);
            kept += end - d - 1;
        }
        let mut at = 0;
        let points: Vec<u32> = fresh
            .iter()
            .map(|&j| {
                at += perm[at..kept].partition_point(|&i| self.before(order, i, j));
                at as u32
            })
            .collect();
        if fresh.len() != dropped.len() {
            perm.truncate(kept);
            room(self.settled, &mut perm, fresh.len());
            perm.resize(kept + fresh.len(), 0);
        }
        let mut end = kept;
        for (k, (&j, &p)) in fresh.iter().zip(&points).enumerate().rev() {
            let p = p as usize;
            perm.copy_within(p..end, p + k + 1);
            perm[p + k] = j;
            end = p;
        }
        self.perms[o] = perm;
        let inserted = points.first().copied().unwrap_or(NONE) as usize;
        let range = first_dropped.min(inserted)..kept + fresh.len();
        let count = fresh.len();
        if count == 0 || count != dropped.len() || range.len() <= self.ranks[o].len() / 4 {
            return range;
        }
        let after_drops = dropped[count - 1] as usize + 1;
        let last_point = points[count - 1] as usize;
        let (old, shifted) = if inserted < first_dropped { (last_point..first_dropped, last_point + count..first_dropped + count) } else { (after_drops..inserted + count, after_drops - count..inserted) };
        if old.len() <= self.ranks[o].len() / 4 {
            return range;
        }
        let shift = (shifted.start as u32).wrapping_sub(old.start as u32);
        let moved = old.start as u32..old.end as u32;
        for rank in &mut self.ranks[o] {
            *rank = rank.wrapping_add(if moved.contains(rank) { shift } else { 0 });
        }
        self.update_ranks(order, range.start..shifted.start);
        shifted.end..range.end
    }

    fn before(&self, order: Order, a: u32, b: u32) -> bool {
        match order {
            Order::Name => self.cmp_name(a, b) == Ordering::Less,
            _ => self.key(order, a) < self.key(order, b),
        }
    }

    fn update_ranks(&mut self, order: Order, range: std::ops::Range<usize>) {
        let n = self.len();
        let (perm, r) = (&self.perms[order as usize], &mut self.ranks[order as usize]);
        room(self.settled, r, n.saturating_sub(r.len()));
        r.resize(n, NONE);
        if !range.is_empty() {
            for (pos, &i) in range.clone().zip(&perm[range]) {
                r[i as usize] = pos as u32;
            }
        }
    }

    fn rank_of(&mut self, order: Order) {
        let mut r = std::mem::take(&mut self.ranks[order as usize]);
        r.clear();
        r.resize(self.len(), NONE);
        for (pos, &i) in self.perms[order as usize].iter().enumerate() {
            r[i as usize] = pos as u32;
        }
        self.ranks[order as usize] = r;
    }

    pub(crate) fn pending_path_ranks(&self) -> Vec<u32> {
        let mut names: Vec<_> = (0..self.len() as u32).filter(|&i| self.listed(i)).collect();
        self.sort_by_name(&mut names);
        let mut ranks = vec![NONE; self.len()];
        for (pos, i) in self.path_perm(&names).into_iter().enumerate() {
            ranks[i as usize] = pos as u32;
        }
        ranks
    }

    fn path_perm(&self, by_name: &[u32]) -> Vec<u32> {
        let n = self.len();
        let slot = |i: u32| -> usize {
            match self.parents[i as usize] {
                NONE => n,
                p if self.attrs[p as usize].bits() & ROOT != 0 => n,
                p => p as usize,
            }
        };
        let mut start = vec![0u32; n + 2];
        for &i in by_name {
            start[slot(i) + 1] += 1;
        }
        for k in 1..start.len() {
            start[k] += start[k - 1];
        }
        let mut kids = vec![0u32; by_name.len()];
        for &i in by_name {
            let s = slot(i);
            kids[start[s] as usize] = i;
            start[s] += 1;
        }
        start.copy_within(..=n, 1);
        start[0] = 0;
        let children = |s: usize| &kids[start[s] as usize..start[s + 1] as usize];
        let has_children = |i: u32| start[i as usize + 1] > start[i as usize];
        let mut out = Vec::with_capacity(by_name.len());
        let mut stack: Vec<u32> = Vec::new();
        out.extend_from_slice(children(n));
        stack.extend(children(n).iter().rev().filter(|&&c| has_children(c)));
        let mut seen = vec![false; n];
        while let Some(d) = stack.pop() {
            if std::mem::replace(&mut seen[d as usize], true) {
                continue;
            }
            out.extend_from_slice(children(d as usize));
            stack.extend(children(d as usize).iter().rev().filter(|&&c| has_children(c)));
        }
        if out.len() < by_name.len() {
            let mut emitted = vec![false; n];
            out.iter().for_each(|&i| emitted[i as usize] = true);
            out.extend(by_name.iter().filter(|&&i| !emitted[i as usize]));
        }
        out
    }

    fn trim_sparse_orders(&mut self) {
        let n = self.by_id.len();
        if n <= self.by_id.capacity() / 3 {
            let ids = &self.ids;
            self.by_id.shrink_to(n + n / 16, |&j| hash::hash(&ids[j as usize]));
        }
        for perm in &mut self.perms {
            if perm.len() <= perm.capacity() / 2 {
                perm.shrink_to(perm.len() + perm.len() / 16);
            }
        }
    }

    pub fn commit(&mut self) -> bool {
        const BULK: usize = 16_384;
        const RETAINED_CHANGES: usize = 65_536;
        self.resolve_orphans();
        let mut removed = self.removed_now.len();
        if self.removed_now.capacity() >= BULK {
            self.removed_now = FxHashMap::default();
        } else {
            self.removed_now.clear();
        }
        if self.removed_dirs > 0 {
            let before = self.live;
            self.cascade();
            removed += before - self.live;
            self.removed_dirs = 0;
        }
        if self.changed.is_empty() {
            return false;
        }
        self.snapshot_revision.take();
        let mut rebuild_path = std::mem::take(&mut self.hierarchy_changed);
        if rebuild_path {
            self.child_counts = Default::default();
        }
        if self.dead_bytes > (self.lower.len() / 4).max(1 << 20) {
            self.compact();
        }
        if self.built == 0 && self.ranks[Order::Name as usize].is_empty() {
            let mut names = std::mem::take(&mut self.changed);
            self.changed_bits.fill(0);
            names.retain(|&i| self.listed(i));
            self.sort_by_name(&mut names);
            self.perms[Order::Name as usize] = names;
            self.rank_of(Order::Name);
            return true;
        }
        let mut fresh = None;
        for order in [Order::Name, Order::Size, Order::Modified] {
            if !self.has_order(order) || self.repair_order(order) {
                continue;
            }
            let entries = fresh.get_or_insert_with(|| self.changed.iter().copied().filter(|&i| self.listed(i)).collect::<Vec<u32>>());
            if order == Order::Name {
                rebuild_path = true;
                self.sort_by_name(entries);
            } else {
                entries.par_sort_unstable_by_key(|&i| self.key(order, i));
            }
            let range = self.merge_into(order, entries);
            self.update_ranks(order, range);
        }
        if rebuild_path && self.has_order(Order::Path) {
            self.built &= !(1 << Order::Path as u8);
            self.perms[Order::Path as usize] = Vec::new();
            self.ranks[Order::Path as usize] = Vec::new();
        }
        for &i in &self.changed {
            self.changed_bits[i as usize / 64] = 0;
        }
        if self.settled && self.changed.len() >= BULK {
            self.trim_sparse_orders();
        }
        self.changed.clear();
        if self.settled {
            self.changed.shrink_to(if removed >= BULK { 0 } else { RETAINED_CHANGES });
        }
        true
    }
}

impl IndexSink for VolumeIndex {
    fn knows(&self, id: u64) -> bool {
        self.lookup(id).is_some()
    }

    fn upsert(&mut self, r: &IndexRecord<'_>) {
        if r.parent != r.id && flit_core::name::is_operation_stage(r.name) {
            return self.remove(r.id);
        }
        let attrs = IndexAttrs::new(r.attrs, r.parent == r.id);
        let existing = self.lookup(r.id);
        let found = existing.or_else(|| self.revive(r.id));
        let i = match found {
            Some(i) => {
                let k = i as usize;
                let moved = self.parent_id(i) != r.parent;
                let renamed = self.name(i) != r.name;
                if existing.is_some() && (self.parents[k] != NONE || r.id == r.parent) && !moved && !renamed && self.sizes[k] == r.size && self.modified[k] == r.modified && self.attrs[k] == attrs {
                    return;
                }
                if renamed {
                    self.dead_bytes += self.lower_len[k] as usize + 1;
                    self.put_name(k, r.name, false);
                }
                self.sizes[k] = r.size;
                self.modified[k] = r.modified;
                let old = self.attrs[k].bits();
                self.attrs[k] = attrs;
                self.removed_dirs += (old & attr::DIR != 0 && attrs.bits() & attr::DIR == 0) as usize;
                if (old ^ attrs.bits()) & ROOT != 0 {
                    self.live = self.live - (old & ROOT == 0) as usize + (attrs.bits() & ROOT == 0) as usize;
                    self.hierarchy_changed = true;
                }
                if moved || self.parents[k] == NONE {
                    let before = self.parents[k];
                    self.resolve(i, r.parent);
                    self.hierarchy_changed |= before != self.parents[k];
                }
                i
            }
            None => {
                let i = self.len() as u32;
                self.make_room();
                self.ids.push(r.id);
                self.parents.push(NONE);
                self.name_off.push(0);
                self.name_len.push(0);
                self.lower_off.push(0);
                self.lower_len.push(0);
                self.put_name(i as usize, r.name, true);
                self.sizes.push(r.size);
                self.modified.push(r.modified);
                self.attrs.push(attrs);
                self.index_id(i);
                self.hierarchy_changed = true;
                self.live += (attrs.bits() & ROOT == 0) as usize;
                self.resolve(i, r.parent);
                i
            }
        };
        self.touch(i);
    }

    fn remove(&mut self, id: u64) {
        if let Some(i) = self.remove_entry(id) {
            self.removed_now.insert(id, i);
        }
    }
}

#[cfg(test)]
#[path = "../test/index.rs"]
mod tests;
