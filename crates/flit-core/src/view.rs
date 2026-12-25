use crate::filter::NameFilter;
use crate::hash::{self, FxHashMap, FxHashSet, FxHasher};
use crate::listing::{attr, reserve_change, ChangeKind, DirChange, DirSnapshot, DirStats, EntryKey, Label, Listing, PropKey};
use crate::path::PathKind;
use crate::sort::{self, GroupField, ViewSpec};
use std::hash::Hasher;
use hashbrown::HashTable;
use std::borrow::Borrow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const STALE: u64 = u64::MAX;

#[derive(Debug)]
struct Memo(AtomicU64);

impl Default for Memo {
    fn default() -> Self {
        Self(AtomicU64::new(STALE))
    }
}

impl Memo {
    fn get(&self, compute: impl FnOnce() -> u64) -> u64 {
        match self.0.load(Ordering::Relaxed) {
            STALE => {
                let v = compute();
                self.0.store(v, Ordering::Relaxed);
                v
            }
            v => v,
        }
    }

    fn clear(&self) {
        self.0.store(STALE, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub first: u32,
    pub start: u32,
    pub line: u32,
    pub count: u32,
    pub collapsed: bool,
    pub id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    Header(usize),
    Row(usize),
}

pub const FOLDER_TYPE: &[u8] = b"/";

pub fn type_key(l: &Listing, i: u32) -> u64 {
    let mut h = FxHasher::default();
    match l.entries[i as usize].is_dir() {
        true => FOLDER_TYPE.iter().for_each(|&b| h.write_u8(b)),
        false => l.ext(i).iter().for_each(|b| h.write_u8(b.to_ascii_lowercase())),
    }
    h.finish()
}

pub fn separator(kind: PathKind) -> u8 {
    if kind == PathKind::Unix {
        b'/'
    } else {
        b'\\'
    }
}

pub fn rel_path(l: &Listing, i: u32, sep: u8, out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(l.folder(i));
    if !out.is_empty() {
        out.push(sep);
    }
    out.extend_from_slice(l.name(i));
}

pub(crate) fn within(path: &[u8], sep: u8, folders: &FxHashSet<Vec<u8>>) -> bool {
    folders.contains(path) || path.iter().enumerate().any(|(cut, &b)| b == sep && folders.contains(&path[..cut]))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub dirs: usize,
    pub files: usize,
}

struct NameIndex {
    first: HashTable<u32>,
    duplicates: FxHashMap<u32, VecDeque<u32>>,
}

impl NameIndex {
    fn new(listing: &Listing) -> Self {
        let mut first = HashTable::with_capacity(listing.len().saturating_sub(listing.nested as usize));
        let mut duplicates = FxHashMap::<u32, VecDeque<u32>>::default();
        let live_root = |i: u32| listing.entries[i as usize].attrs & (attr::DELETED | attr::NESTED) == 0;
        let mut rows = 0..listing.len() as u32;
        while let Some(i) = rows.next() {
            if !live_root(i) {
                continue;
            }
            let name = listing.name(i);
            let row = *first.entry(hash::hash(name), |&j| listing.name(j) == name, |&j| hash::hash(listing.name(j))).or_insert(i).get();
            if row != i {
                while !rows.is_empty() && live_root(rows.start) && listing.name(rows.start) == name {
                    rows.start += 1;
                }
                duplicates.entry(row).or_default().extend(i..rows.start);
            }
        }
        Self { first, duplicates }
    }

    fn remove(&mut self, listing: &Listing, i: u32) {
        let Ok(mut entry) = self.first.find_entry(hash::hash(listing.name(i)), |&j| j == i) else { return };
        if let Some(mut rows) = self.duplicates.remove(&i) {
            if let Some(next) = rows.pop_front() {
                *entry.get_mut() = next;
                if !rows.is_empty() {
                    self.duplicates.insert(next, rows);
                }
                return;
            }
        }
        entry.remove();
    }
}

#[derive(Default)]
struct TreeRows {
    open: FxHashSet<Vec<u8>>,
    roots: Vec<u32>,
    links: Vec<TreeLink>,
    first: u32,
    dirty: bool,
}

struct TreeLink {
    next: u32,
    child: u32,
}

fn clear_for_order<T>(buffer: &mut Vec<T>, len: usize) {
    if buffer.capacity() >= 4096 && len <= buffer.capacity() / 8 {
        *buffer = Vec::new();
    } else {
        buffer.clear();
    }
}

impl TreeRows {
    fn build_links(&mut self, l: &Listing, order: &[u32], sep: u8) {
        let mut heads = FxHashMap::default();
        self.links.resize_with(order.len(), || TreeLink { next: u32::MAX, child: u32::MAX });
        for (at, &i) in order.iter().enumerate().rev() {
            self.links[at].next = heads.insert(l.folder(i), at as u32).unwrap_or(u32::MAX);
        }
        self.first = heads.get(&b""[..]).copied().unwrap_or(u32::MAX);
        let mut path = Vec::new();
        for (link, &i) in self.links.iter_mut().zip(order) {
            if l.entries[i as usize].is_dir() {
                rel_path(l, i, sep, &mut path);
                link.child = heads.get(path.as_slice()).copied().unwrap_or(u32::MAX);
            }
        }
    }

    fn collect(&mut self, l: &Listing, order: &[u32], sep: u8, rows: &mut Vec<u32>, grouped: bool, keep: impl Fn(u32) -> bool) {
        if self.open.is_empty() {
            rows.extend(order.iter().copied().filter(|&i| l.folder(i).is_empty() && keep(i)));
            if grouped {
                self.roots.extend_from_slice(rows);
            }
            return;
        }
        if self.links.is_empty() {
            self.build_links(l, order, sep);
        }
        let mut stack = Vec::new();
        let (mut at, mut root) = (self.first, u32::MAX);
        loop {
            let Some(link) = self.links.get(at as usize) else {
                let Some(parent) = stack.pop() else { break };
                (at, root) = parent;
                continue;
            };
            let i = order[at as usize];
            let branch = if root == u32::MAX { i } else { root };
            if keep(i) {
                rows.push(i);
                if grouped {
                    self.roots.push(branch);
                }
            }
            if link.child != u32::MAX && self.open.contains(l.folder(order[link.child as usize])) {
                if link.next != u32::MAX {
                    stack.push((link.next, root));
                }
                (at, root) = (link.child, branch);
            } else {
                at = link.next;
            }
        }
    }
}

pub struct DirView {
    snap: Arc<DirSnapshot>,
    sel: Vec<u64>,
    sel_count: usize,
    sel_rev: u64,
    intent: u64,
    pub focus: Option<u32>,
    pub anchor: Option<u32>,
    names: Option<NameIndex>,
    filter: Option<NameFilter>,
    pick: Option<(bool, Option<Arc<crate::pick::Filter>>)>,
    groups: Vec<Group>,
    collapsed: FxHashSet<u64>,
    shown: Option<Vec<u32>>,
    tree: Option<Box<TreeRows>>,
    hidden_types: FxHashSet<u64>,
    hidden_companions: Option<FxHashSet<u32>>,
    shaped: Option<Vec<u32>>,
    pos: Vec<u32>,
    stale_sizes: FxHashSet<u32>,
    dirs: Memo,
    selected_size: Memo,
    live_size: Memo,
    shown_dirs: Memo,
    all: Memo,
}

impl DirView {
    pub fn new(snap: Arc<DirSnapshot>) -> Self {
        let mut v = Self {
            snap,
            sel: Vec::new(),
            sel_count: 0,
            sel_rev: 0,
            intent: 0,
            focus: None,
            anchor: None,
            names: None,
            filter: None,
            pick: None,
            groups: Vec::new(),
            collapsed: FxHashSet::default(),
            shown: None,
            tree: None,
            hidden_types: FxHashSet::default(),
            hidden_companions: None,
            shaped: None,
            pos: Vec::new(),
            stale_sizes: FxHashSet::default(),
            dirs: Memo::default(),
            selected_size: Memo::default(),
            live_size: Memo::default(),
            shown_dirs: Memo::default(),
            all: Memo::default(),
        };
        v.regroup();
        v
    }

    pub fn set_shape(&mut self, tree: Option<FxHashSet<Vec<u8>>>, hidden_types: FxHashSet<u64>) {
        if self.tree_open() == tree.as_ref() && self.hidden_types == hidden_types && !self.tree.as_ref().is_some_and(|t| t.dirty) {
            return;
        }
        if let Some(open) = tree {
            self.tree.get_or_insert_with(Default::default).open = open;
        } else {
            self.tree = None;
        }
        self.hidden_types = hidden_types;
        self.regroup_rows();
        self.prune();
    }

    pub fn tree_open(&self) -> Option<&FxHashSet<Vec<u8>>> {
        self.tree.as_ref().map(|tree| &tree.open)
    }

    pub(crate) fn edit_tree_paths(&mut self, edit: impl FnOnce(&mut FxHashSet<Vec<u8>>) -> bool) {
        if let Some(tree) = &mut self.tree {
            tree.dirty |= edit(&mut tree.open);
        }
    }

    pub(crate) fn apply_shape(&mut self, enabled: bool, saved: &mut FxHashSet<Vec<u8>>, hidden_types: &FxHashSet<u64>) {
        if enabled != self.tree.is_some() {
            if enabled {
                self.tree = Some(Box::new(TreeRows { open: std::mem::take(saved), ..Default::default() }));
            } else if let Some(tree) = self.tree.take() {
                *saved = tree.open;
            }
        } else if !self.tree.as_ref().is_some_and(|t| t.dirty) && self.hidden_types == *hidden_types {
            return;
        }
        self.hidden_types.clone_from(hidden_types);
        self.regroup_rows();
        self.prune();
    }

    pub fn type_hidden(&self, key: u64) -> bool {
        self.hidden_types.contains(&key)
    }

    pub(crate) fn shows_nested(&self) -> bool {
        let view = &self.snap.view;
        self.snap.listing.nested > 0 && (view.deep || view.tree)
    }

    pub(crate) fn drop_nested(&mut self) {
        let snap = Arc::make_mut(&mut self.snap);
        snap.view.deep = false;
        let (listing, order) = (&snap.listing, &mut snap.order);
        order.retain(|&i| listing.is_root(i));
        self.rows_changed();
        self.prune();
    }

    pub fn separator(&self) -> u8 {
        let l = &self.snap.listing;
        match self.snap.path.kind() {
            PathKind::Computer if !l.is_empty() && l.name(0).starts_with(b"/") => 0,
            kind => separator(kind),
        }
    }

    pub fn depth(&self, i: u32) -> usize {
        let f = self.snap.listing.folder(i);
        if f.is_empty() {
            0
        } else {
            1 + f.iter().filter(|&&b| b == self.separator()).count()
        }
    }

    pub fn shaped_rows(&self) -> &[u32] {
        self.shaped.as_deref().unwrap_or(self.base_rows())
    }

    pub fn shown_counts(&self) -> Counts {
        let rows = self.rows();
        let l = self.listing();
        let dirs = self.shown_dirs.get(|| rows.iter().filter(|&&i| l.entries[i as usize].is_dir()).count() as u64) as usize;
        Counts { dirs, files: rows.len() - dirs }
    }

    pub fn all_counts(&self) -> Counts {
        let packed = self.all.get(|| {
            let (l, v) = (self.listing(), ViewSpec { hide_dirs: false, hide_files: false, ..self.snap.view });
            let (mut d, mut f) = (0u64, 0u64);
            for i in 0..l.len() as u32 {
                if sort::visible(l, i, &v) {
                    if l.entries[i as usize].is_dir() {
                        d += 1
                    } else {
                        f += 1
                    }
                }
            }
            d << 32 | f
        });
        Counts { dirs: (packed >> 32) as usize, files: (packed & 0xFFFF_FFFF) as usize }
    }

    fn reshape(&mut self, grouped: bool) {
        let mut rows = self.shaped.take().unwrap_or_default();
        let l = &self.snap.listing;
        let sep = self.separator();
        let nested = l.nested > 0 && self.snap.view.tree;
        if let Some(tree) = &mut self.tree {
            tree.dirty = false;
            if nested && grouped {
                clear_for_order(&mut tree.roots, self.snap.order.len());
            } else {
                tree.roots = Vec::new();
            }
            if !nested {
                tree.links = Vec::new();
            }
        }
        let tree = self.tree.as_mut().filter(|_| nested);
        if self.snap.view.hide_companions && self.hidden_companions.is_none() {
            self.hidden_companions = Some(crate::companions::hidden(l, self.snap.path.case_sensitive()));
        }
        let companions = self.hidden_companions.as_ref().filter(|_| self.snap.view.hide_companions);
        if tree.is_none() && self.hidden_types.is_empty() && self.pick.is_none() && companions.is_none_or(FxHashSet::is_empty) {
            self.pos = Vec::new();
            return;
        }
        let keep = |i: u32| {
            self.filter.as_ref().is_none_or(|f| f.matched(i))
                && (self.hidden_types.is_empty() || !self.hidden_types.contains(&type_key(l, i)))
                && !companions.is_some_and(|hidden| hidden.contains(&i))
                && self.pick.as_ref().is_none_or(|(directories, filter)| l.entries[i as usize].is_dir() || (!directories && filter.as_ref().is_none_or(|f| f.matches_with_mime(l.name(i), l.picker_mime.get(&i).map(AsRef::as_ref)))))
        };
        rows.clear();
        match tree {
            Some(tree) => tree.collect(l, &self.snap.order, sep, &mut rows, grouped, keep),
            None => rows.extend(self.base_rows().iter().copied().filter(|&i| keep(i))),
        }
        if rows.capacity() >= 4096 && rows.len() <= rows.capacity() / 8 {
            rows.shrink_to_fit();
        }
        if self.pos.len() == l.len() {
            self.pos.fill(u32::MAX);
        } else {
            self.pos = vec![u32::MAX; l.len()];
        }
        for (r, &i) in rows.iter().enumerate() {
            self.pos[i as usize] = r as u32;
        }
        self.shaped = Some(rows);
    }

    pub fn snap(&self) -> &Arc<DirSnapshot> {
        &self.snap
    }

    pub fn replace(&mut self, snap: Arc<DirSnapshot>) {
        self.snap = snap;
        self.names = None;
        self.hidden_companions = None;
        self.rows_changed();
        self.prune();
    }

    #[inline]
    pub fn rows(&self) -> &[u32] {
        match &self.shown {
            Some(s) => s,
            None => self.shaped_rows(),
        }
    }

    #[inline]
    pub fn base_rows(&self) -> &[u32] {
        match &self.filter {
            Some(f) => f.rows(),
            None => &self.snap.order,
        }
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub fn lines(&self) -> usize {
        self.rows().len() + self.groups.len()
    }

    pub fn line(&self, n: usize) -> Option<Line> {
        if n >= self.lines() {
            return None;
        }
        if self.groups.is_empty() {
            return Some(Line::Row(n));
        }
        let g = self.groups.partition_point(|gr| gr.line as usize <= n) - 1;
        let gr = &self.groups[g];
        Some(match n - gr.line as usize {
            0 => Line::Header(g),
            k => Line::Row(gr.start as usize + k - 1),
        })
    }

    pub fn line_of_row(&self, r: usize) -> usize {
        r + self.groups.partition_point(|gr| gr.start as usize <= r)
    }

    pub fn row_at_line(&self, n: usize) -> usize {
        match self.line(n) {
            Some(Line::Row(r)) => r,
            Some(Line::Header(g)) => self.groups[g].start as usize,
            None => self.rows().len(),
        }
    }

    pub fn toggle_group(&mut self, g: usize) {
        let Some(id) = self.groups.get(g).map(|gr| gr.id) else { return };
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        } else if self.collapsed.is_empty() {
            self.collapsed = FxHashSet::default();
        }
        self.regroup();
        self.prune();
    }

    pub fn fold_all(&mut self, collapsed: bool) {
        if collapsed {
            self.collapsed.clear();
            self.collapsed.extend(self.groups.iter().map(|g| g.id));
        } else {
            self.collapsed = FxHashSet::default();
        }
        self.regroup();
        self.prune();
    }

    fn regroup(&mut self) {
        if let Some(tree) = &mut self.tree {
            clear_for_order(&mut tree.links, self.snap.order.len());
        }
        self.regroup_rows();
    }

    fn regroup_rows(&mut self) {
        self.dirs.clear();
        self.sizes_changed();
        self.shown_dirs.clear();
        self.all.clear();
        self.groups.clear();
        self.shown = None;
        let view = self.snap.view;
        let field = view.group.field;
        let grouped = field != GroupField::None || self.snap.listing.saved_servers != 0;
        self.reshape(grouped);
        if !grouped {
            self.groups = Vec::new();
            return;
        }
        let l = &self.snap.listing;
        let base = match (&self.shaped, &self.filter) {
            (Some(s), _) => s.as_slice(),
            (None, Some(f)) => f.rows(),
            (None, None) => &self.snap.order,
        };
        let keys = self.tree.as_ref().filter(|tree| tree.roots.len() == base.len()).map_or(base, |tree| tree.roots.as_slice());
        let fold = !self.collapsed.is_empty();
        let mut shown = Vec::new();
        let mut r = 0;
        while r < base.len() {
            let first = keys[r];
            let (key, bytes) = (sort::group_key(l, first, &view).0, sort::group_bytes(l, first, field));
            let same = |&i: &u32| sort::group_key(l, i, &view).0 == key && sort::group_bytes(l, i, field).eq_ignore_ascii_case(bytes);
            let end = r + 1 + keys[r + 1..].partition_point(same);
            let id = sort::group_id(l, first, &view);
            let collapsed = fold && self.collapsed.contains(&id);
            let start = if fold { shown.len() } else { r };
            if fold && !collapsed {
                shown.extend_from_slice(&base[r..end]);
            }
            let line = (start + self.groups.len()) as u32;
            self.groups.push(Group { first: base[r], start: start as u32, line, count: (end - r) as u32, collapsed, id });
            r = end;
        }
        if fold {
            self.shown = Some(shown);
        }
    }

    fn rows_changed(&mut self) {
        self.refilter();
        self.regroup();
    }

    #[inline]
    pub fn listing(&self) -> &Listing {
        &self.snap.listing
    }

    pub fn row_of(&self, i: u32) -> Option<usize> {
        if self.shaped.is_some() && self.shown.is_none() {
            return self.pos.get(i as usize).filter(|&&r| r != u32::MAX).map(|&r| r as usize);
        }
        let s = &self.snap;
        match sort::find_row(&s.listing, &s.keys, &s.view, self.rows(), i) {
            Some(r) => Some(r),
            None => self.rows().iter().position(|&p| p == i),
        }
    }

    pub fn find(&mut self, name: &[u8]) -> Option<u32> {
        let l = &self.snap.listing;
        let names = self.names.get_or_insert_with(|| NameIndex::new(l));
        names.first.find(hash::hash(name), |&i| l.name(i) == name).copied()
    }

    pub fn locate(&self, keys: &[EntryKey]) -> Vec<Option<u32>> {
        self.locate_where(keys, |i| self.is_visible(i))
    }

    pub(crate) fn locate_live(&self, keys: &[EntryKey]) -> Vec<Option<u32>> {
        self.locate_where(keys, |i| self.listing().entries[i as usize].attrs & attr::DELETED == 0)
    }

    fn locate_where(&self, keys: &[EntryKey], accept: impl Fn(u32) -> bool) -> Vec<Option<u32>> {
        let l = self.listing();
        let mut found = vec![None; keys.len()];
        let mut wanted = FxHashMap::<&[u8], smallvec::SmallVec<[usize; 1]>>::default();
        for (k, key) in keys.iter().enumerate() {
            wanted.entry(&key.name).or_default().push(k);
        }
        for i in 0..l.len() as u32 {
            if wanted.is_empty() {
                break;
            }
            let name = l.name(i);
            let Some(open) = wanted.get_mut(name) else { continue };
            open.retain(|k| {
                let hit = keys[*k].names(l, i) && accept(i);
                if hit {
                    found[*k] = Some(i);
                }
                !hit
            });
            if open.is_empty() {
                wanted.remove(name);
            }
        }
        found
    }

    pub(crate) fn is_visible(&self, i: u32) -> bool {
        let (l, v) = (&self.snap.listing, &self.snap.view);
        let root = || self.tree.as_ref().and_then(|tree| tree.roots.get(*self.pos.get(i as usize)? as usize)).copied().unwrap_or(i);
        (i as usize) < l.len()
            && sort::visible(l, i, v)
            && self.filter.as_ref().is_none_or(|f| f.matched(i))
            && (self.shaped.is_none() || self.pos.get(i as usize).is_some_and(|&r| r != u32::MAX))
            && (self.groups.is_empty() || self.collapsed.is_empty() || !self.collapsed.contains(&sort::group_id(l, root(), v)))
    }

    #[inline]
    pub fn is_selected(&self, i: u32) -> bool {
        self.sel.get(i as usize / 64).is_some_and(|w| w >> (i % 64) & 1 != 0)
    }

    pub fn intent(&self) -> u64 {
        self.intent
    }

    pub(crate) fn carry_intent(&mut self, intent: u64) {
        self.intent = intent;
    }

    pub fn set_selected(&mut self, i: u32, on: bool) {
        self.intent += 1;
        self.mark(i, on);
    }

    pub(crate) fn mark(&mut self, i: u32, on: bool) {
        let w = i as usize / 64;
        if w >= self.sel.len() {
            if !on {
                return;
            }
            self.sel.resize(w + 1, 0);
        }
        let bit = 1u64 << (i % 64);
        let was = self.sel[w] & bit != 0;
        if was != on {
            self.sel[w] ^= bit;
            self.selected_size.clear();
            if on {
                self.sel_count += 1
            } else {
                self.sel_count -= 1
            }
            self.sel_rev += 1;
        }
    }

    pub fn clear_selection(&mut self) {
        self.intent += 1;
        self.unmark();
    }

    pub(crate) fn unmark(&mut self) {
        self.sel.clear();
        self.sel_count = 0;
        self.sel_rev += 1;
        self.selected_size.clear();
    }

    pub fn select_all(&mut self) {
        self.clear_selection();
        for r in 0..self.rows().len() {
            let i = self.rows()[r];
            self.set_selected(i, true);
        }
    }

    pub fn invert_selection(&mut self) {
        for r in 0..self.rows().len() {
            let i = self.rows()[r];
            let on = !self.is_selected(i);
            self.set_selected(i, on);
        }
    }

    pub fn select_rows(&mut self, a: usize, b: usize) {
        let (lo, hi) = (a.min(b), a.max(b).min(self.rows().len().saturating_sub(1)));
        for r in lo..=hi {
            let i = self.rows()[r];
            self.set_selected(i, true);
        }
    }

    pub fn selected_count(&self) -> usize {
        self.sel_count
    }

    pub fn selection_rev(&self) -> u64 {
        self.sel_rev
    }

    fn marked(&self) -> impl Iterator<Item = u32> + '_ {
        self.sel.iter().copied().enumerate().flat_map(|(w, mut bits)| {
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let i = (w * 64) as u32 + bits.trailing_zeros();
                bits &= bits - 1;
                Some(i)
            })
        })
    }

    pub fn selected(&self) -> impl Iterator<Item = u32> + '_ {
        self.marked().filter(|&i| self.is_visible(i))
    }

    pub fn selected_size(&self) -> u64 {
        self.selected_size.get(|| {
            let l = self.listing();
            self.selected().map(|i| &l.entries[i as usize]).filter(|e| !e.is_dir() || e.attrs & attr::SIZE_KNOWN != 0).fold(0u64, |sum, e| sum.saturating_add(e.size))
        })
    }

    pub fn dir_count(&self) -> usize {
        self.dirs.get(|| self.base_rows().iter().filter(|&&i| self.listing().entries[i as usize].is_dir()).count() as u64) as usize
    }

    pub fn live_size(&self) -> u64 {
        self.live_size.get(|| self.listing().entries.iter().filter(|e| e.attrs & attr::DELETED == 0).fold(0u64, |sum, e| sum.saturating_add(e.size)))
    }

    fn prune(&mut self) {
        let gone: Vec<u32> = self.marked().chain(self.focus).chain(self.anchor).filter(|&i| !self.is_visible(i)).collect();
        for i in gone {
            self.mark(i, false);
            if self.focus == Some(i) {
                self.focus = None;
            }
            if self.anchor == Some(i) {
                self.anchor = None;
            }
        }
    }

    pub fn apply(&mut self, c: &DirChange) {
        self.apply_all([c]);
    }

    pub(crate) fn apply_all<C: Borrow<DirChange>>(&mut self, changes: impl IntoIterator<Item = C>) -> bool {
        self.apply_changes(changes, Vec::new())
    }

    pub(crate) fn replace_nested(&mut self, rows: Vec<(u32, Option<Vec<u8>>)>) -> bool {
        self.apply_changes(std::iter::empty::<DirChange>(), rows)
    }

    fn apply_changes<C: Borrow<DirChange>>(&mut self, changes: impl IntoIterator<Item = C>, nested: Vec<(u32, Option<Vec<u8>>)>) -> bool {
        let mut touched = Vec::new();
        let mut old_row = None;
        let mut incremental = sort::incremental(&self.snap.view);
        let mut stable = self.snap.view.sort.field == sort::SortField::Name && self.snap.view.group.field == GroupField::None;
        let mut relabeled = false;
        let mut companions_changed = false;
        let (mut lost_sel, mut lost_focus) = (false, false);
        let mut gone_dirs = FxHashSet::default();
        let sep = self.separator();
        for (i, name) in nested {
            incremental = false;
            companions_changed = true;
            let (selected, focused, anchored) = (self.is_selected(i), self.focus == Some(i), self.anchor == Some(i));
            let snap = Arc::make_mut(&mut self.snap);
            let l = &mut snap.listing;
            let entry = l.entries[i as usize];
            if entry.is_dir() {
                let mut path = Vec::new();
                rel_path(l, i, sep, &mut path);
                gone_dirs.insert(path);
            }
            l.mark_deleted(i);
            touched.push(i);
            let Some(name) = name else {
                lost_sel |= selected;
                lost_focus |= focused;
                continue;
            };
            let folder = l.folder(i).to_vec();
            let renamed = l.push_nested(&name, entry.meta(), entry.accessed, &folder);
            snap.keys.push_change(snap.listing.label(renamed));
            touched.push(renamed);
            if selected {
                self.mark(i, false);
                self.mark(renamed, true);
            }
            if focused {
                self.focus = Some(renamed);
            }
            if anchored {
                self.anchor = Some(renamed);
            }
        }
        for c in changes {
            let c = c.borrow();
            if c.name.len() > u16::MAX as usize {
                continue;
            }
            let existing = self.find(&c.name);
            if existing.is_none() && c.kind == ChangeKind::Removed {
                continue;
            }
            if let Some(i) = existing.filter(|_| c.kind == ChangeKind::Removed) {
                lost_sel |= self.is_selected(i);
                lost_focus |= self.focus == Some(i);
            }
            let snap = Arc::make_mut(&mut self.snap);
            if incremental && touched.is_empty() {
                if let Some(i) = existing.filter(|&i| sort::visible(&snap.listing, i, &snap.view)) {
                    old_row = sort::find_row(&snap.listing, &snap.keys, &snap.view, &snap.order, i);
                    incremental = old_row.is_some();
                }
            }
            let i = match existing {
                Some(i) if c.kind == ChangeKind::Removed => {
                    if snap.listing.nested > 0 && snap.listing.entries[i as usize].is_dir() {
                        gone_dirs.insert(c.name.clone());
                    }
                    snap.listing.mark_deleted(i);
                    companions_changed = true;
                    if let Some(names) = &mut self.names {
                        names.remove(&snap.listing, i);
                    }
                    i
                }
                Some(i) => {
                    let mut meta = c.meta.unwrap_or_default();
                    let known = snap.listing.entries[i as usize];
                    if known.is_dir() && known.attrs & attr::SIZE_KNOWN != 0 && meta.attrs & (attr::DIR | attr::LINK | attr::SIZE_KNOWN) == attr::DIR {
                        (meta.size, meta.attrs) = (known.size, meta.attrs | attr::SIZE_KNOWN);
                        self.stale_sizes.insert(i);
                    }
                    let relevant = attr::DIR | attr::DELETED | attr::STREAM;
                    let changed_attrs = snap.listing.entries[i as usize].attrs ^ meta.attrs;
                    stable &= changed_attrs == 0;
                    companions_changed |= changed_attrs & relevant != 0;
                    snap.listing.set_meta(i, meta);
                    relabeled |= match &c.label {
                        Label::Keep => false,
                        Label::Set(label) if snap.listing.labeled(i) == Some(label.as_str()) => false,
                        Label::Set(label) => {
                            snap.listing.set_label(i, label);
                            true
                        }
                        Label::Clear => snap.listing.clear_label(i),
                    };
                    i
                }
                None => {
                    companions_changed = true;
                    reserve_change(&mut snap.listing.names, c.name.len());
                    reserve_change(&mut snap.listing.entries, 1);
                    let i = snap.listing.push(&c.name, c.meta.unwrap_or_default());
                    if let Label::Set(label) = &c.label {
                        snap.listing.set_label(i, label);
                    }
                    snap.keys.push_change(snap.listing.label(i));
                    if let Some(m) = &mut self.names {
                        m.first.insert_unique(hash::hash(snap.listing.name(i)), i, |&j| hash::hash(snap.listing.name(j)));
                    }
                    i
                }
            };
            touched.push(i);
        }
        if !gone_dirs.is_empty() {
            for i in 0..self.snap.listing.len() as u32 {
                let l = &self.snap.listing;
                if l.entries[i as usize].attrs & (attr::NESTED | attr::DELETED) == attr::NESTED && within(l.folder(i), sep, &gone_dirs) {
                    lost_sel |= self.is_selected(i);
                    lost_focus |= self.focus == Some(i);
                    incremental = false;
                    Arc::make_mut(&mut self.snap).listing.mark_deleted(i);
                    touched.push(i);
                }
            }
        }
        if relabeled {
            let snap = Arc::make_mut(&mut self.snap);
            snap.keys.rebuild(&snap.listing);
        }
        let l = &self.snap.listing;
        let gone = (lost_sel || lost_focus).then(|| self.rows().iter().position(|&i| l.entries[i as usize].attrs & attr::DELETED != 0 && (self.is_selected(i) || self.focus == Some(i)))).flatten();
        if companions_changed {
            self.hidden_companions = None;
        }
        if !touched.is_empty() {
            let membership_changed = self.filter.as_mut().is_some_and(|f| f.refresh_entries(&self.snap.listing, &touched, relabeled));
            if incremental && stable && !relabeled && !companions_changed {
                if !membership_changed {
                    self.sizes_changed();
                    return false;
                }
            } else if incremental && touched.len() == 1 {
                self.reposition(touched[0], old_row);
            } else {
                self.reorder(touched);
            }
            self.rows_changed();
            self.prune();
        }
        let Some(row) = gone else { return false };
        let select = lost_sel && self.sel_count == 0;
        if !select && !lost_focus {
            return false;
        }
        let Some(&i) = self.rows().get(row.min(self.rows().len().saturating_sub(1))) else { return false };
        self.focus = Some(i);
        self.anchor = Some(i);
        if select {
            self.mark(i, true);
        }
        select
    }

    fn full_sort(&mut self) {
        let snap = Arc::make_mut(&mut self.snap);
        let mut o = std::mem::take(&mut snap.order);
        sort::sort_apart(&snap.listing, &snap.keys, snap.view, &mut o);
        snap.order = o;
    }

    fn reposition(&mut self, i: u32, old: Option<usize>) {
        let snap = Arc::make_mut(&mut self.snap);
        let (l, k, view, order) = (&snap.listing, &snap.keys, &snap.view, &mut snap.order);
        let before = |&j: &u32| sort::cmp(l, k, view, j, i).is_lt();
        match (old, sort::visible(l, i, view)) {
            (None, false) => {}
            (None, true) => {
                reserve_change(order, 1);
                order.insert(order.partition_point(before), i);
            }
            (Some(p), false) => {
                order.remove(p);
            }
            (Some(p), true) => {
                if p > 0 && !before(&order[p - 1]) {
                    let start = order[..p].partition_point(before);
                    order[start..=p].rotate_right(1);
                } else if order.get(p + 1).is_some_and(before) {
                    let end = p + 1 + order[p + 1..].partition_point(before);
                    order[p..end].rotate_left(1);
                }
            }
        }
    }

    fn reorder(&mut self, mut touched: Vec<u32>) {
        if !sort::incremental(&self.snap.view) {
            return self.full_sort();
        }
        const SEARCHED: usize = 64;
        let snap = Arc::make_mut(&mut self.snap);
        let (l, k, view) = (&snap.listing, &snap.keys, snap.view);
        touched.sort_unstable();
        touched.dedup();
        if touched.len() <= SEARCHED {
            snap.order.retain(|o| touched.binary_search(o).is_err());
        } else {
            let mut moved = vec![false; l.len()];
            for &i in &touched {
                moved[i as usize] = true;
            }
            snap.order.retain(|&i| !moved[i as usize]);
        }
        touched.retain(|&i| sort::visible(l, i, &view));
        touched.sort_unstable_by(|&a, &b| sort::cmp(l, k, &view, a, b));
        let kept = snap.order.len();
        reserve_change(&mut snap.order, touched.len());
        snap.order.resize(kept + touched.len(), 0);
        let mut end = kept;
        for (j, &i) in touched.iter().enumerate().rev() {
            let p = snap.order[..end].partition_point(|&o| sort::cmp(l, k, &view, o, i).is_lt());
            snap.order.copy_within(p..end, p + j + 1);
            snap.order[p + j] = i;
            end = p;
        }
    }

    pub(crate) fn stale_sizes(&self) -> &FxHashSet<u32> {
        &self.stale_sizes
    }

    pub(crate) fn recounting(&mut self, i: u32) {
        self.stale_sizes.remove(&i);
    }

    pub(crate) fn recount_later(&mut self, i: u32) {
        self.stale_sizes.insert(i);
    }

    pub(crate) fn recount_cancelled(&mut self, rows: impl IntoIterator<Item = u32>) {
        let l = &self.snap.listing;
        self.stale_sizes.extend(rows.into_iter().filter(|&i| l.entries[i as usize].attrs & attr::SIZE_KNOWN != 0));
    }

    pub fn set_dir_stats_many(&mut self, items: &[(u32, DirStats)]) {
        self.update_stats(items.iter().map(|&(i, stats)| (i, Some(stats))));
    }

    pub fn set_dir_stats(&mut self, i: u32, stats: DirStats) {
        self.update_stats([(i, Some(stats))]);
    }

    pub fn invalidate_dir_stats(&mut self, i: u32) {
        self.invalidate_dir_stats_many([i]);
    }

    pub(crate) fn invalidate_dir_stats_many(&mut self, rows: impl IntoIterator<Item = u32>) {
        self.update_stats(rows.into_iter().map(|i| (i, None)));
    }

    fn update_stats(&mut self, items: impl IntoIterator<Item = (u32, Option<DirStats>)>) {
        use sort::SortField;
        let view = self.snap.view;
        let reorder = matches!(view.sort.field, SortField::Size | SortField::Items | SortField::Files | SortField::Folders | SortField::Volume | SortField::FolderUsage | SortField::Percent)
            || matches!(view.group.field, GroupField::Size | GroupField::Items | GroupField::Volume | GroupField::FolderUsage | GroupField::Percent);
        let mut touched = smallvec::SmallVec::<[u32; 1]>::new();
        let mut old_row = None;
        let mut changed = false;
        for (i, stats) in items {
            let Some(e) = self.listing().entries.get(i as usize).copied() else { continue };
            if e.attrs & attr::DELETED != 0 {
                continue;
            }
            let mut meta = e.meta();
            if let Some(stats) = stats {
                meta.size = stats.size;
                meta.attrs |= attr::SIZE_KNOWN;
            } else {
                self.stale_sizes.remove(&i);
                if !e.is_dir() || e.attrs & attr::VOLUME != 0 || (e.attrs & attr::SIZE_KNOWN == 0 && e.size == 0 && self.listing().stats(i).is_none()) {
                    continue;
                }
                meta.size = 0;
                meta.attrs &= !attr::SIZE_KNOWN;
            }
            if reorder {
                if touched.is_empty() && sort::incremental(&view) && sort::visible(self.listing(), i, &view) {
                    old_row = sort::find_row(self.listing(), &self.snap.keys, &view, &self.snap.order, i).or_else(|| self.snap.order.iter().position(|&p| p == i));
                }
                touched.push(i);
            }
            let snap = Arc::make_mut(&mut self.snap);
            if let Some(stats) = stats {
                snap.listing.set_stats(i, stats);
            }
            snap.listing.set_meta(i, meta);
            changed = true;
        }
        if !changed {
            return;
        }
        if reorder {
            if touched.len() == 1 && sort::incremental(&view) {
                self.reposition(touched[0], old_row);
            } else {
                self.reorder(touched.into_vec());
            }
            self.rows_changed();
            self.prune();
        } else {
            self.sizes_changed();
        }
    }

    fn sizes_changed(&self) {
        self.selected_size.clear();
        self.live_size.clear();
    }

    pub fn graft(&mut self, folder: &[u8], child: &Listing) -> usize {
        self.graft_many([(folder, child)])
    }

    pub(crate) fn graft_many<'a>(&mut self, children: impl IntoIterator<Item = (&'a [u8], &'a Listing)>) -> usize {
        let snap = Arc::make_mut(&mut self.snap);
        let start = snap.listing.len() as u32;
        for (folder, child) in children {
            for k in 0..child.len() as u32 {
                let e = child.entries[k as usize];
                if e.attrs & (attr::DELETED | attr::NESTED) != 0 {
                    continue;
                }
                let name = child.name(k);
                reserve_change(&mut snap.listing.entries, 1);
                reserve_change(&mut snap.listing.names, name.len() + folder.len());
                let i = snap.listing.push_nested(name, e.meta(), e.accessed, folder);
                snap.listing.set_tags(i, e.tags);
                if let Some(mime) = child.picker_mime.get(&k) {
                    snap.listing.picker_mime.insert(i, mime.clone());
                }
                if let Some(label) = child.labeled(k) {
                    snap.listing.set_label(i, label);
                }
                snap.keys.push_change(snap.listing.label(i));
                if let Some(s) = child.stats(k) {
                    snap.listing.set_stats(i, s);
                }
            }
        }
        let added = snap.listing.len() as u32 - start;
        if added > 0 {
            self.hidden_companions = None;
            self.reorder((start..start + added).collect());
            self.rows_changed();
            self.prune();
        }
        added as usize
    }

    pub fn set_tags(&mut self, changes: &[(u32, u32)]) {
        let snap = Arc::make_mut(&mut self.snap);
        let touched: Vec<u32> = changes.iter().filter(|&&(i, m)| snap.listing.entries.get(i as usize).is_some_and(|e| e.tags != m)).map(|&(i, _)| i).collect();
        for &(i, m) in changes {
            if (i as usize) < snap.listing.len() {
                snap.listing.set_tags(i, m);
            }
        }
        let v = snap.view;
        if !touched.is_empty() {
            let sort_tags = v.sort.field == sort::SortField::Tag || v.group.field == GroupField::Tag;
            if let Some(f) = &mut self.filter {
                f.refresh_entries(&self.snap.listing, &touched, false);
            }
            if sort_tags {
                self.reorder(touched);
            }
            if sort_tags || self.filter.is_some() {
                self.rows_changed();
                self.prune();
            }
        }
    }

    pub fn set_props(&mut self, keys: Vec<(u32, Option<PropKey>)>) {
        let l = self.listing();
        let changed: Vec<(u32, Option<PropKey>)> = keys.into_iter().filter(|(i, k)| (*i as usize) < l.len() && l.props.get(i) != k.as_ref()).collect();
        if changed.is_empty() {
            return;
        }
        let snap = Arc::make_mut(&mut self.snap);
        let mut touched = Vec::with_capacity(changed.len());
        for (i, k) in changed {
            match k {
                Some(k) => snap.listing.props.insert(i, k),
                None => snap.listing.props.remove(&i),
            };
            touched.push(i);
        }
        if snap.view.needs_props() {
            self.reorder(touched);
            self.rows_changed();
            self.prune();
        }
    }

    pub fn set_git(&mut self, git: Option<Arc<crate::git::GitInfo>>) {
        let same = match (&self.snap.listing.git, &git) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if same {
            return;
        }
        Arc::make_mut(&mut self.snap).listing.git = git;
    }

    pub fn merge_order(&mut self, order: Vec<u32>, view: ViewSpec, base_len: usize) {
        if let Err(order) = self.try_merge_order(order, view, base_len) {
            self.install_order(order, view, None);
        }
    }

    pub(crate) fn try_merge_order(&mut self, mut order: Vec<u32>, view: ViewSpec, base_len: usize) -> Result<(), Vec<u32>> {
        let snap = &self.snap;
        let l = &snap.listing;
        if base_len > l.len() {
            return Err(order);
        }
        let mergeable = sort::incremental(&view) && {
            let omitted = order.len() < base_len;
            order.retain(|&i| sort::visible(l, i, &view));
            if omitted {
                let reordered = ViewSpec { sort: view.sort, group: view.group, ..snap.view };
                let expected = if base_len == l.len() && view == reordered { snap.order.len() } else { (0..base_len as u32).filter(|&i| sort::visible(l, i, &view)).count() };
                if order.len() != expected {
                    return Err(order);
                }
            }
            sort::is_sorted(l, &snap.keys, &view, &order)
        };
        self.install_order(order, view, mergeable.then_some(base_len));
        Ok(())
    }

    fn install_order(&mut self, order: Vec<u32>, view: ViewSpec, base_len: Option<usize>) {
        if view.group != self.snap.view.group {
            self.collapsed = FxHashSet::default();
        }
        let snap = Arc::make_mut(&mut self.snap);
        let len = snap.listing.len();
        snap.order = order;
        snap.view = view;
        match base_len {
            None => self.full_sort(),
            Some(start) if start < len => self.reorder((start as u32..len as u32).collect()),
            Some(_) => {}
        }
        self.rows_changed();
        self.prune();
    }

    pub(crate) fn set_pick_filter(&mut self, directories: bool, filter: Option<Arc<crate::pick::Filter>>) {
        if !directories && filter.is_none() {
            return;
        }
        if self.pick.as_ref().is_some_and(|(d, f)| {
            *d == directories
                && match (f, &filter) {
                    (Some(f), Some(g)) => Arc::ptr_eq(f, g),
                    (None, None) => true,
                    _ => false,
                }
        }) {
            return;
        }
        self.pick = Some((directories, filter));
        self.rows_changed();
        self.prune();
    }

    pub fn filter_needle(&self) -> Option<&str> {
        self.filter.as_ref().and_then(NameFilter::needle)
    }

    pub fn set_filter(&mut self, text: &str) {
        self.apply_filter(NameFilter::new(text));
    }

    pub(crate) fn apply_filter(&mut self, filter: Option<NameFilter>) {
        let prev = self.filter.take();
        self.filter = filter;
        match (&mut self.filter, prev) {
            (Some(f), Some(p)) if f.narrows(&p) => f.refine(p, &self.snap.listing, &self.snap.order),
            _ => self.refilter(),
        }
        self.regroup();
        self.prune();
    }

    pub(crate) fn filter_invalid(&self) -> bool {
        self.filter.as_ref().is_some_and(NameFilter::invalid)
    }

    pub fn is_filtered(&self) -> bool {
        self.filter.is_some()
    }

    pub fn total_rows(&self) -> usize {
        self.snap.order.len()
    }

    fn refilter(&mut self) {
        if let Some(f) = &mut self.filter {
            f.sync(&self.snap.listing, &self.snap.order);
        }
    }
}

#[cfg(test)]
#[path = "../test/view.rs"]
mod tests;
