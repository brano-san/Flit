use crate::engine::{at_root, at_volume_root, on_volume, path_ids, Cancel, Visibility};
use crate::index::{VolumeIndex, NONE};
use crate::proto::{Message, VolumeState};
use crate::session::SharedIndex;
use flit_core::listing::attr;
use flit_core::path::FsPath;
use flit_core::Meta;
use flit_proto::listing::{check_name, EntryBatch};
use rayon::prelude::*;
use std::ops::Range;
use std::time::{Duration, Instant};

pub const MAX_ENTRIES: usize = 5 << 20;
pub const MAX_NAMES: usize = 256 << 20;
const FRAME_ENTRIES: usize = 1 << 15;
const FRAME_NAMES: usize = 4 << 20;
const PATIENCE: Duration = Duration::from_secs(5);

struct Node {
    parent: u32,
    key: u64,
    size: u64,
    name: Range<usize>,
    dir: bool,
}

struct Branch {
    volume: String,
    path: FsPath,
    nodes: Vec<Node>,
    names: Vec<u8>,
}

fn start(v: &VolumeIndex, path: &FsPath, cancel: Cancel<'_>) -> Option<u32> {
    if at_volume_root(v, path) {
        return Some(NONE);
    }
    match path_ids(v, path, cancel)?.as_slice() {
        [one] if v.is_dir(*one) => Some(*one),
        _ => None,
    }
}

fn children(v: &VolumeIndex, cancel: Cancel<'_>) -> Option<(Vec<u32>, Vec<u32>)> {
    let n = v.len();
    let slot = |i: u32| {
        let parent = v.parents[i as usize];
        if !v.listed(i) || !v.anchored(i) {
            None
        } else if at_root(v, parent) {
            Some(n)
        } else {
            Some(parent as usize)
        }
    };
    let mut first = vec![0u32; n + 2];
    for i in 0..n as u32 {
        if let Some(at) = slot(i) {
            first[at + 1] += 1;
        }
    }
    if cancel() {
        return None;
    }
    for at in 1..first.len() {
        first[at] += first[at - 1];
    }
    let mut next = first.clone();
    let mut order = vec![0u32; first[n + 1] as usize];
    for i in 0..n as u32 {
        if let Some(at) = slot(i) {
            order[next[at] as usize] = i;
            next[at] += 1;
        }
    }
    (!cancel()).then_some((first, order))
}

fn gather(v: &VolumeIndex, path: &FsPath, cancel: Cancel<'_>) -> Option<Branch> {
    let top = start(v, path, cancel)?;
    let (first, order) = children(v, cancel)?;
    let windows_names = v.sep == b'\\';
    let key = if top == NONE { u64::MAX } else { v.ids[top as usize] };
    let mut out = Branch { volume: v.id.clone(), path: path.clone(), nodes: vec![Node { parent: 0, key, size: 0, name: 0..0, dir: true }], names: Vec::new() };
    let mut folders = vec![(0u32, if top == NONE { v.len() } else { top as usize })];
    let mut at = 0;
    while let Some(&(parent, slot)) = folders.get(at) {
        at += 1;
        if at.is_multiple_of(4096) && cancel() {
            return None;
        }
        for &i in &order[first[slot] as usize..first[slot + 1] as usize] {
            let name = v.name(i);
            if check_name(name, windows_names).is_err() {
                continue;
            }
            if out.nodes.len() >= MAX_ENTRIES || out.names.len() + name.len() > MAX_NAMES {
                return None;
            }
            let start = out.names.len();
            out.names.extend_from_slice(name);
            let dir = v.is_dir(i);
            if dir {
                folders.push((out.nodes.len() as u32, i as usize));
            }
            out.nodes.push(Node { parent, key: v.ids[i as usize], size: if dir { 0 } else { v.sizes[i as usize] }, name: start..out.names.len(), dir });
        }
    }
    Some(out)
}

impl Branch {
    fn full_path(&self, mut at: usize) -> Vec<u8> {
        let mut parts = Vec::new();
        while at != 0 {
            parts.push(&self.names[self.nodes[at].name.clone()]);
            at = self.nodes[at].parent as usize;
        }
        let mut out = self.path.as_bytes().to_vec();
        for part in parts.into_iter().rev() {
            if out.last() != Some(&self.path.sep()) {
                out.push(self.path.sep());
            }
            out.extend_from_slice(part);
        }
        out
    }

    fn open_folders(&self, access: Option<&dyn Visibility>, cancel: Cancel<'_>) -> Option<Vec<bool>> {
        let Some(access) = access else { return Some(self.nodes.iter().map(|n| n.dir).collect()) };
        let open = (0..self.nodes.len()).into_par_iter().map(|at| self.nodes[at].dir && !cancel() && access.can_open(&self.volume, self.nodes[at].key, &self.full_path(at))).collect();
        (!cancel()).then_some(open)
    }

    fn send(&self, open: &[bool], out: &mut dyn FnMut(Message)) {
        let mut ids = vec![NONE; self.nodes.len()];
        ids[0] = 0;
        let mut next = 1;
        let (mut entries, mut parents) = (EntryBatch::default(), Vec::new());
        for (at, node) in self.nodes.iter().enumerate().skip(1) {
            let parent = ids[node.parent as usize];
            if parent == NONE || !open[node.parent as usize] {
                continue;
            }
            ids[at] = next;
            next += 1;
            entries.push(&self.names[node.name.clone()], Meta { size: node.size, attrs: if node.dir { attr::DIR } else { 0 }, ..Default::default() });
            parents.push(parent);
            if entries.len() >= FRAME_ENTRIES || entries.names.len() >= FRAME_NAMES {
                out(Message::Sizes { entries: std::mem::take(&mut entries), parents: std::mem::take(&mut parents) });
            }
        }
        if !entries.is_empty() {
            out(Message::Sizes { entries, parents });
        }
    }
}

pub fn sizes(shared: &SharedIndex, path: &FsPath, access: Option<&dyn Visibility>, stopped: Cancel<'_>, out: &mut dyn FnMut(Message)) -> bool {
    let started = Instant::now();
    let cancel = || stopped() || started.elapsed() >= PATIENCE;
    let ready = shared.status().1.into_iter().filter(|v| v.state == VolumeState::Ready).map(|v| v.id).collect::<Vec<_>>();
    let branch = {
        let engine = shared.read();
        let volume = engine.volumes.iter().find(|v| ready.contains(&v.id) && on_volume(v, path));
        volume.and_then(|v| gather(v, path, &cancel))
    };
    let Some(branch) = branch else { return false };
    let Some(open) = branch.open_folders(access, &cancel).filter(|open| open[0]) else { return false };
    branch.send(&open, out);
    true
}

#[cfg(test)]
#[path = "../test/sizes.rs"]
mod tests;
