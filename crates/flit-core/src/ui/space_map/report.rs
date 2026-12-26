use super::group::Group;
use crate::path::FsPath;
use std::cmp::Reverse;

pub const DIR: u16 = 0;
pub const NO_EXTENSION: u16 = 1;
pub const RARE_EXTENSION: u16 = 2;
pub const FIRST_EXTENSION: u16 = 3;
const DETACHED: u32 = u32::MAX;
const CHAIN_SHARE: u64 = 97;
const TOP_FILES: usize = 200;

#[derive(Default, Debug)]
pub struct Item {
    pub bytes: u64,
    pub disk: u64,
    pub parent: u32,
    pub files: u32,
    start: u32,
    first: u32,
    count: u32,
    len: u16,
    pub kind: u16,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Totals {
    pub bytes: u64,
    pub disk: u64,
    pub files: u32,
}

impl Totals {
    pub(super) fn add(&mut self, other: Totals) {
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.disk = self.disk.saturating_add(other.disk);
        self.files = self.files.saturating_add(other.files);
    }

    pub(super) fn cut(&mut self, other: Totals) {
        self.bytes = self.bytes.saturating_sub(other.bytes);
        self.disk = self.disk.saturating_sub(other.disk);
        self.files = self.files.saturating_sub(other.files);
    }
}

#[derive(Clone, PartialEq, Debug)]
struct Entry {
    parent: u32,
    bytes: u64,
    disk: u64,
    len: u16,
    kind: u16,
}

#[derive(Clone, PartialEq, Default, Debug)]
pub struct Batch {
    entries: Vec<Entry>,
    names: Vec<u8>,
    pub kinds: Vec<String>,
    folded: Vec<(u32, Totals)>,
    pub partial: bool,
}

impl Batch {
    pub fn push(&mut self, parent: u32, name: &[u8], kind: u16, bytes: u64, disk: u64) {
        self.entries.push(Entry { parent, bytes, disk, len: name.len() as u16, kind });
        self.names.extend_from_slice(name);
    }

    pub fn fold(&mut self, parent: u32, bytes: u64, disk: u64, files: u32) {
        let more = Totals { bytes, disk, files };
        match self.folded.last_mut().filter(|(dir, _)| *dir == parent) {
            Some((_, sum)) => sum.add(more),
            None => self.folded.push((parent, more)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.folded.is_empty() && self.kinds.is_empty() && !self.partial
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KindSum {
    pub kind: u16,
    pub total: Totals,
}

#[derive(Default, Debug)]
pub struct Digest {
    pub kinds: Vec<KindSum>,
    pub top: Vec<u32>,
}

#[derive(Default, Debug)]
pub struct Report {
    items: Vec<Item>,
    names: Vec<u8>,
    order: Vec<u32>,
    sorted: Vec<u64>,
    kinds: Vec<(String, Group)>,
    pub logical: bool,
    pub partial: bool,
    pub folded: bool,
}

impl Report {
    pub fn new() -> Self {
        Self { items: vec![Item::default()], order: vec![0], sorted: vec![0], kinds: vec![Default::default(); FIRST_EXTENSION as usize], ..Self::default() }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.len() < 2
    }

    pub fn item(&self, id: u32) -> &Item {
        &self.items[id as usize]
    }

    pub fn is_dir(&self, id: u32) -> bool {
        self.item(id).kind == DIR
    }

    pub fn extension(&self, kind: u16) -> &str {
        self.kinds.get(kind as usize).map_or("", |(ext, _)| ext)
    }

    pub fn kind_of(&self, ext: &str) -> Option<u16> {
        self.kinds.iter().position(|(known, _)| !ext.is_empty() && known == ext).map(|k| k as u16)
    }

    pub(in crate::ui) fn group(&self, kind: u16) -> Group {
        self.kinds.get(kind as usize).map_or(Group::Other, |(_, group)| *group)
    }

    pub fn size(&self, id: u32) -> u64 {
        let n = self.item(id);
        if self.logical {
            n.bytes
        } else {
            n.disk
        }
    }

    pub fn measure(&self, total: Totals) -> u64 {
        if self.logical {
            total.bytes
        } else {
            total.disk
        }
    }

    pub fn totals(&self, id: u32) -> Totals {
        let n = self.item(id);
        Totals { bytes: n.bytes, disk: n.disk, files: n.files }
    }

    pub fn apply(&mut self, batch: Batch) {
        self.kinds.extend(batch.kinds.into_iter().map(|ext| {
            let group = Group::of(&ext);
            (ext, group)
        }));
        self.partial |= batch.partial;
        self.items.reserve(batch.entries.len());
        let mut at = 0;
        let mut run = (0, Totals::default());
        for e in batch.entries {
            let name = &batch.names[at..at + e.len as usize];
            at += e.len as usize;
            if e.parent != run.0 {
                self.grow(run.0, std::mem::take(&mut run.1));
                run.0 = e.parent;
            }
            let file = Totals { bytes: e.bytes, disk: e.disk, files: u32::from(e.kind != DIR) };
            run.1.add(file);
            self.insert(e.parent, name, e.kind, file);
        }
        self.grow(run.0, run.1);
        self.folded |= !batch.folded.is_empty();
        for (dir, total) in batch.folded {
            self.grow(dir, total);
        }
    }

    fn insert(&mut self, parent: u32, name: &[u8], kind: u16, total: Totals) {
        let id = self.items.len() as u32;
        self.items.push(Item { parent, kind, bytes: total.bytes, disk: total.disk, files: total.files, start: self.names.len() as u32, len: name.len() as u16, ..Item::default() });
        self.names.extend_from_slice(name);
        self.order.push(id);
        if id.is_multiple_of(64) {
            self.sorted.push(0);
        }
        let dir = &mut self.items[parent as usize];
        if dir.count == 0 && dir.first == 0 {
            dir.first = id;
        }
        let slot = dir.first + dir.count;
        dir.count += 1;
        self.order.swap(slot as usize, id as usize);
        self.stale(parent);
    }

    fn grow(&mut self, dir: u32, total: Totals) {
        if total != Totals::default() {
            self.climb(dir, |sum| sum.add(total));
        }
    }

    fn climb(&mut self, mut id: u32, change: impl Fn(&mut Totals)) {
        loop {
            let mut sum = self.totals(id);
            change(&mut sum);
            let n = &mut self.items[id as usize];
            (n.bytes, n.disk, n.files) = (sum.bytes, sum.disk, sum.files);
            let up = n.parent;
            self.stale(id);
            if id == 0 || up == DETACHED {
                return;
            }
            id = up;
        }
    }

    fn stale(&mut self, id: u32) {
        self.sorted[id as usize / 64] &= !(1 << (id % 64));
    }

    pub fn measure_logical(&mut self, logical: bool) {
        self.logical = logical;
        self.sorted.fill(0);
    }

    pub fn sort(&mut self, id: u32) {
        let (word, bit) = (id as usize / 64, 1 << (id % 64));
        let Some(n) = self.items.get(id as usize).filter(|n| n.count > 0 && self.sorted[word] & bit == 0) else { return };
        let (items, logical) = (&self.items, self.logical);
        let size = |id: u32| {
            let n = &items[id as usize];
            if logical {
                n.bytes
            } else {
                n.disk
            }
        };
        self.order[n.first as usize..(n.first + n.count) as usize].sort_unstable_by_key(|&id| (Reverse(size(id)), id));
        self.sorted[word] |= bit;
    }

    pub fn children(&self, id: u32) -> &[u32] {
        let Some(n) = self.items.get(id as usize) else { return &[] };
        self.order.get(n.first as usize..(n.first + n.count) as usize).unwrap_or_default()
    }

    pub fn name(&self, id: u32) -> &[u8] {
        let n = self.item(id);
        &self.names[n.start as usize..n.start as usize + n.len as usize]
    }

    pub fn attached(&self, mut id: u32) -> bool {
        while id != 0 {
            let Some(n) = self.items.get(id as usize).filter(|n| n.parent != DETACHED) else { return false };
            id = n.parent;
        }
        !self.items.is_empty()
    }

    pub fn within(&self, mut id: u32, top: u32) -> bool {
        while id != top {
            if id == 0 || id == DETACHED {
                return false;
            }
            id = self.item(id).parent;
        }
        true
    }

    pub fn trail(&self, mut id: u32, top: u32) -> Vec<u32> {
        let mut out = Vec::new();
        while id != top && id != 0 && id != DETACHED {
            out.push(id);
            id = self.item(id).parent;
        }
        out.reverse();
        out
    }

    pub fn path(&self, base: &FsPath, id: u32) -> FsPath {
        let parts: Vec<&[u8]> = self.trail(id, 0).into_iter().map(|id| self.name(id)).collect();
        if parts.is_empty() {
            return base.clone();
        }
        base.join(&parts.join(&base.sep()))
    }

    pub fn find(&self, base: &FsPath, path: &FsPath) -> Option<u32> {
        if path.same(base) {
            return Some(0);
        }
        if !path.is_inside(base) {
            return None;
        }
        let exact = base.case_sensitive();
        path.components().skip(base.components().count()).try_fold(0, |id, part| {
            self.children(id).iter().copied().find(|&child| {
                let name = self.name(child);
                name == part || (!exact && name.eq_ignore_ascii_case(part))
            })
        })
    }

    pub fn remove(&mut self, id: u32) -> bool {
        if id == 0 || !self.attached(id) {
            return false;
        }
        let total = self.totals(id);
        let parent = std::mem::replace(&mut self.items[id as usize].parent, DETACHED);
        let dir = &mut self.items[parent as usize];
        let (first, count) = (dir.first as usize, dir.count as usize);
        dir.count -= 1;
        if let Some(at) = self.order[first..first + count].iter().position(|&n| n == id) {
            self.order[first + at..first + count].rotate_left(1);
        }
        self.climb(parent, |sum| sum.cut(total));
        true
    }

    pub fn chain(&mut self, id: u32) -> u32 {
        let whole = self.size(id);
        let mut end = id;
        if whole == 0 {
            return end;
        }
        loop {
            self.sort(end);
            let Some(&next) = self.children(end).first() else { break };
            if !self.is_dir(next) || self.children(next).is_empty() || u128::from(self.size(next)) * 100 < u128::from(whole) * u128::from(CHAIN_SHARE) {
                break;
            }
            end = next;
        }
        end
    }

    pub fn digest(&self, root: u32, only: Option<u16>) -> Digest {
        let mut sums = vec![Totals::default(); self.kinds.len()];
        let mut top = std::collections::BinaryHeap::with_capacity(TOP_FILES + 1);
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for &id in self.children(dir) {
                let n = self.item(id);
                if n.kind == DIR {
                    stack.push(id);
                    continue;
                }
                sums[n.kind as usize].add(self.totals(id));
                if only.is_none_or(|k| k == n.kind) {
                    let key = Reverse((self.size(id), Reverse(id)));
                    if top.len() < TOP_FILES {
                        top.push(key);
                    } else if top.peek().is_some_and(|least| key < *least) {
                        top.pop();
                        top.push(key);
                    }
                }
            }
        }
        let mut kinds: Vec<KindSum> = sums.into_iter().enumerate().filter(|(_, total)| total.files != 0).map(|(k, total)| KindSum { kind: k as u16, total }).collect();
        kinds.sort_unstable_by_key(|sum| (Reverse(self.measure(sum.total)), sum.kind));
        Digest { kinds, top: top.into_sorted_vec().into_iter().map(|Reverse((_, Reverse(id)))| id).collect() }
    }
}

#[cfg(test)]
#[path = "../../../test/ui/space_map/report.rs"]
mod tests;
