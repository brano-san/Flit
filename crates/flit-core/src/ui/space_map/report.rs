use crate::path::FsPath;
use crate::provider::OpCtl;

#[derive(Default, Debug)]
pub struct Item {
    pub bytes: u64,
    pub parent: u32,
    start: u32,
    len: u16,
    pub kind: u16,
    first: u32,
    count: u32,
    pub(super) rank: u32,
}

#[derive(Default, Debug)]
pub struct Summary {
    pub ext: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Default, Debug)]
pub struct Report {
    pub items: Vec<Item>,
    names: Vec<u8>,
    order: Vec<u32>,
    pub kinds: Vec<Summary>,
    pub ranking: Vec<u16>,
    pub partial: bool,
    pub folded: bool,
}

impl Report {
    pub fn new() -> Self {
        Self { items: vec![Item::default()], kinds: vec![Summary::default(), Summary::default(), Summary::default()], ..Self::default() }
    }

    pub fn push(&mut self, parent: u32, name: &[u8], kind: u16, bytes: u64) -> Option<u32> {
        if kind != 0 {
            let sum = &mut self.kinds[kind as usize];
            sum.files += 1;
            sum.bytes = sum.bytes.saturating_add(bytes);
        }
        let id = self.items.len();
        let dir = &mut self.items[parent as usize];
        if id >= 1 << 21 || self.names.len() + name.len() > 1 << 26 || name.len() > u16::MAX as usize || (kind != 0 && (id >= 1 << 20 || self.names.len() + name.len() > 1 << 25)) {
            self.folded = true;
            self.partial |= kind == 0;
            dir.bytes = dir.bytes.saturating_add(bytes);
            return None;
        }
        dir.count += 1;
        self.items.push(Item { parent, kind, bytes, start: self.names.len() as u32, len: name.len() as u16, ..Item::default() });
        self.names.extend_from_slice(name);
        Some(id as u32)
    }

    pub fn finish(&mut self, ctl: &OpCtl) {
        self.finish_with(|| ctl.is_cancelled());
    }

    fn finish_with(&mut self, mut cancelled: impl FnMut() -> bool) {
        if cancelled() {
            return;
        }
        self.items.shrink_to_fit();
        self.names.shrink_to_fit();
        let mut offset = 0;
        for node in &mut self.items {
            node.first = offset;
            offset += node.count;
            node.count = 0;
        }
        let mut order = std::mem::take(&mut self.order);
        order.resize(offset as usize, 0);
        for id in (1..self.items.len()).rev() {
            if id % 4096 == 0 && cancelled() {
                return;
            }
            let n = &self.items[id];
            let (parent, bytes) = (n.parent, n.bytes);
            let dir = &mut self.items[parent as usize];
            order[(dir.first + dir.count) as usize] = id as u32;
            dir.count += 1;
            dir.bytes = dir.bytes.saturating_add(bytes);
        }
        for i in 0..self.items.len() {
            let n = &self.items[i];
            if n.count == 0 {
                continue;
            }
            if cancelled() {
                return;
            }
            let children = &mut order[n.first as usize..(n.first + n.count) as usize];
            children.sort_unstable_by_key(|&id| (std::cmp::Reverse(self.items[id as usize].bytes), id));
            for (rank, &id) in children.iter().enumerate() {
                self.items[id as usize].rank = rank as u32;
            }
        }
        self.ranking = (1..self.kinds.len() as u16).filter(|&k| self.kinds[k as usize].files != 0).collect();
        self.ranking.sort_unstable_by_key(|&k| std::cmp::Reverse(self.kinds[k as usize].bytes));
        self.order = order;
    }

    pub fn children(&self, id: u32) -> &[u32] {
        let Some(n) = self.items.get(id as usize) else { return &[] };
        self.order.get(n.first as usize..(n.first + n.count) as usize).unwrap_or_default()
    }

    pub fn name(&self, id: u32) -> &[u8] {
        let n = &self.items[id as usize];
        &self.names[n.start as usize..n.start as usize + n.len as usize]
    }

    pub fn path(&self, base: &FsPath, mut id: u32) -> FsPath {
        if id == 0 {
            return base.clone();
        }
        let mut parts = Vec::new();
        while id != 0 {
            parts.push(self.name(id));
            id = self.items[id as usize].parent;
        }
        parts.reverse();
        base.join(&parts.join(&base.sep()))
    }
}

#[cfg(test)]
#[path = "../../../test/ui/space_map/report.rs"]
mod tests;
