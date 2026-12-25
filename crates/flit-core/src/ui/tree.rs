use super::entry::branch;
use super::tab::TreeFold;
use super::{App, Effect, Focus, LayoutMode, Tab};
use crate::hash::{hash, FxHashMap, FxHashSet};
use crate::input::{Key, Mods};
use crate::listing::EntryKey;
use crate::path::FsPath;
use crate::provider::{GenToken, ProviderRequest, SnapshotSlot};
use crate::render::Rect;
use crate::view::{rel_path, within, Line};
use hashbrown::HashTable;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Expansion {
    Open,
    Recursive,
    Children,
}

pub(super) struct Probe {
    rel: Vec<u8>,
    gen: u64,
    slot: Arc<SnapshotSlot>,
    cancel: GenToken,
    all: bool,
}

pub(super) struct Awaited {
    pub keys: Vec<EntryKey>,
    pub focus: Option<EntryKey>,
    pub intent: u64,
    pub scroll: f32,
}

#[derive(Default)]
pub(super) struct TreeState {
    saved_open: FxHashSet<Vec<u8>>,
    pub loaded: FxHashSet<Vec<u8>>,
    pub probes: Vec<Probe>,
    pub awaited: Option<Awaited>,
    pub swallow: Option<char>,
}

impl TreeState {
    pub(super) fn saved_open_is_empty(&self) -> bool {
        self.saved_open.is_empty()
    }

    pub(super) fn reset(&mut self) {
        self.saved_open.clear();
        self.loaded.clear();
        self.drop_probes();
    }

    pub(super) fn awaits_folder(&self, rel: &[u8], sep: u8) -> bool {
        self.probes.iter().any(|p| rel.strip_prefix(p.rel.as_slice()).is_some_and(|rest| rest.first().is_none_or(|&b| b == sep)))
    }

    pub(super) fn drop_probes(&mut self) {
        for p in self.probes.drain(..) {
            p.cancel.set(u64::MAX);
        }
    }
}

impl Tab {
    fn open_paths(&self) -> &FxHashSet<Vec<u8>> {
        self.view.as_ref().and_then(|v| v.tree_open()).unwrap_or(&self.tree.saved_open)
    }

    fn edit_open_paths(&mut self, edit: impl FnOnce(&mut FxHashSet<Vec<u8>>) -> bool) {
        if let Some(view) = self.view.as_mut().filter(|v| v.tree_open().is_some()) {
            view.edit_tree_paths(edit);
        } else {
            edit(&mut self.tree.saved_open);
        }
    }

    pub(super) fn open_branch(&mut self, rel: Vec<u8>) {
        self.edit_open_paths(|paths| paths.insert(rel));
    }

    pub(super) fn save_tree_paths(&mut self) {
        if let Some(view) = &mut self.view {
            view.edit_tree_paths(|paths| {
                self.tree.saved_open = std::mem::take(paths);
                !self.tree.saved_open.is_empty()
            });
        }
    }

    fn close_branch(&mut self, rel: &[u8], sep: u8, all: bool) {
        if all {
            self.close_branches(|path| path.starts_with(rel) && (path.len() == rel.len() || path[rel.len()] == sep));
        } else {
            self.edit_open_paths(|paths| paths.remove(rel));
        }
    }

    fn close_branches(&mut self, mut matches: impl FnMut(&[u8]) -> bool) {
        self.edit_open_paths(|paths| {
            let before = paths.len();
            paths.retain(|path| !matches(path));
            paths.len() != before
        });
        for probe in &mut self.tree.probes {
            if probe.all && matches(&probe.rel) {
                probe.all = false;
            }
        }
    }

    pub(super) fn forget_branches(&mut self, gone: &FxHashSet<Vec<u8>>) {
        let sep = self.view.as_ref().map_or(b'\\', |v| v.separator());
        let inside = |path: &[u8]| within(path, sep, gone);
        self.close_branches(inside);
        self.tree.loaded.retain(|path| !inside(path));
        self.tree.probes.retain(|p| {
            let gone = inside(&p.rel);
            if gone {
                p.cancel.set(u64::MAX);
            }
            !gone
        });
    }

    pub(super) fn holds_folder(&self, rel: &[u8]) -> bool {
        self.deep_loaded() || self.tree.loaded.contains(rel)
    }

    pub(super) fn expects_folder(&self, rel: &[u8]) -> bool {
        self.holds_folder(rel) || self.tree.probes.iter().any(|p| p.rel == rel)
    }

    pub(super) fn branch_touched(&self, items: &[(FsPath, FsPath)]) -> bool {
        if self.deep_loaded() {
            return !items.is_empty();
        }
        let Some(v) = &self.view else { return false };
        let probed = self.tree.probes.iter().map(|p| &p.rel);
        self.tree.loaded.iter().chain(probed).filter_map(|rel| branch(v.listing(), &self.view_loc, rel)).any(|folder| {
            let folder = folder.path();
            items.iter().flat_map(|(from, to)| [from, to]).any(|path| path.is_inside(folder) || folder == path || folder.is_inside(path))
        })
    }

    fn settle_awaited(&mut self) {
        let Some(mut awaited) = self.tree.awaited.take() else { return };
        let Some(v) = self.view.as_mut().filter(|v| v.intent() == awaited.intent) else { return };
        let focus = awaited.focus.take();
        awaited.keys.extend(focus.clone());
        let mut found = v.locate(&awaited.keys);
        if focus.is_some() {
            awaited.keys.pop();
            match found.pop().flatten() {
                Some(i) => (v.focus, v.anchor) = (Some(i), Some(i)),
                None => awaited.focus = focus,
            }
        }
        found.iter().flatten().for_each(|&i| v.mark(i, true));
        let mut found = found.iter();
        awaited.keys.retain(|_| found.next().is_some_and(Option::is_none));
        if (!awaited.keys.is_empty() || awaited.focus.is_some()) && !self.tree.probes.is_empty() {
            self.tree.awaited = Some(awaited);
        }
    }

    pub(super) fn apply_shape(&mut self) {
        if let Some(v) = &mut self.view {
            v.apply_shape(self.mode == LayoutMode::Tree, &mut self.tree.saved_open, &self.hidden_types);
        }
    }

    pub(super) fn deep_loaded(&self) -> bool {
        self.view.as_ref().is_some_and(|v| v.snap().gen == self.deep_gen && v.snap().done)
    }
}

impl App {
    pub(super) fn shape_view(&mut self) {
        self.tab_mut().apply_shape();
        self.compute_dir_sizes();
        self.layout();
        self.dirty = true;
    }

    pub(super) fn tree_slot(&self, c: Rect) -> Option<(usize, bool)> {
        if self.layout.mode != LayoutMode::Tree {
            return None;
        }
        let v = self.tab().view.as_ref()?;
        let line = self.line_at(&self.flow(), c.x + 1.0, c.y + c.h / 2.0)?;
        let Line::Row(r) = v.line(line)? else { return None };
        let i = *v.rows().get(r)?;
        Some((v.depth(i), v.listing().entries[i as usize].is_dir()))
    }

    pub(super) fn chevron_rect(&self, row: usize) -> Option<Rect> {
        let c = self.row_rect(row)?;
        let (depth, dir) = self.tree_slot(c)?;
        let ind = self.tree_indent();
        dir.then(|| Rect::new(c.x + self.cs(10.0) + ind * depth as f32, c.y, ind, c.h))
    }

    pub(super) fn on_chevron(&self, x: f32, y: f32, row: usize) -> bool {
        self.chevron_rect(row).is_some_and(|r| r.contains(x, y))
    }

    fn rel_of(&self, i: u32) -> Option<Vec<u8>> {
        let v = self.tab().view.as_ref()?;
        let l = v.listing();
        let mut rel = Vec::with_capacity(rel_len(l, i));
        rel_path(l, i, v.separator(), &mut rel);
        Some(rel)
    }

    pub(super) fn is_open_in_tree(&self, i: u32) -> bool {
        let Some(v) = &self.tab().view else { return false };
        let l = v.listing();
        if l.folder(i).is_empty() {
            return self.tab().open_paths().contains(l.name(i));
        }
        self.rel_of(i).is_some_and(|r| self.tab().open_paths().contains(&r))
    }

    fn tree_targets(&self, parents: bool) -> Vec<u32> {
        let t = self.tab();
        let Some(v) = &t.view else { return Vec::new() };
        let l = v.listing();
        let mut out = Vec::with_capacity(v.selected_count().max(1));
        out.extend(v.selected());
        if out.is_empty() {
            out.extend(v.focus);
        }
        let parents = parents && out.len() < l.len();
        let mut wanted = FxHashSet::default();
        out.retain(|&i| {
            let dir = l.entries[i as usize].is_dir();
            if !dir && parents && !l.folder(i).is_empty() {
                wanted.insert(parent_parts(l.folder(i), v.separator()));
            }
            dir
        });
        if !wanted.is_empty() {
            for (p, entry) in l.entries.iter().enumerate() {
                let i = p as u32;
                if entry.is_dir() && entry.attrs & crate::listing::attr::DELETED == 0 && wanted.remove(&(l.folder(i), l.name(i))) {
                    out.push(i);
                    if wanted.is_empty() {
                        break;
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn parent_of(&self, i: u32) -> Option<u32> {
        let v = self.tab().view.as_ref()?;
        let l = v.listing();
        let folder = l.folder(i);
        if folder.is_empty() {
            return None;
        }
        let (up, name) = parent_parts(folder, v.separator());
        (0..l.len() as u32).find(|&p| l.entries[p as usize].attrs & (crate::listing::attr::DIR | crate::listing::attr::DELETED) == crate::listing::attr::DIR && l.name(p) == name && l.folder(p) == up)
    }

    fn shown_rows(&self) -> usize {
        self.tab().view.as_ref().map_or(0, |v| v.rows().len())
    }

    fn fold_tree(&mut self, parent: Option<u32>, before: usize) {
        let after = self.shown_rows();
        let animate = self.animations;
        let t = self.tab_mut();
        let Some(parent) = parent.filter(|_| animate) else { return };
        if after == before {
            t.motion.fold_parent = Some(parent);
            return;
        }
        let Some(line) = t.view.as_ref().and_then(|v| v.row_of(parent)).map(|r| t.view.as_ref().map_or(0, |v| v.line_of_row(r)) + 1) else { return };
        t.motion.fold = Some(TreeFold { line, lines: after as isize - before as isize, parent, since: std::time::Instant::now() });
    }

    pub(super) fn tree_open(&mut self, all: bool) {
        let (before, targets) = (self.shown_rows(), self.tree_targets(false));
        let paths = targets.iter().filter_map(|&i| self.rel_of(i)).collect();
        self.expand(paths, if all { Expansion::Recursive } else { Expansion::Open });
        self.shape_view();
        self.fold_tree(targets.first().copied(), before);
    }

    pub(super) fn tree_close(&mut self, all: bool) {
        let (before, targets) = (self.shown_rows(), self.tree_targets(true));
        let sep = self.tab().view.as_ref().map_or(b'\\', |v| v.separator());
        if all && targets.len() > 4 {
            let Some(snap) = self.tab().view.as_ref().map(|v| v.snap().clone()) else { return };
            let l = &snap.listing;
            let mut paths = HashTable::with_capacity(targets.len());
            let mut scratch = Vec::new();
            for &i in &targets {
                rel_path(l, i, sep, &mut scratch);
                paths.insert_unique(hash(&scratch), i, |&j| hash(&self.rel_of(j).unwrap_or_default()));
            }
            let mut contains = |path: &[u8]| {
                paths
                    .find(hash(path), |&i| {
                        rel_path(l, i, sep, &mut scratch);
                        scratch == path
                    })
                    .is_some()
            };
            let mut lengths = None;
            self.tab_mut().close_branches(|path| {
                if contains(path) {
                    return true;
                }
                let lengths = lengths.get_or_insert_with(|| {
                    let mut lengths: Vec<_> = targets.iter().map(|&i| rel_len(l, i)).collect();
                    lengths.sort_unstable();
                    lengths.dedup();
                    lengths
                });
                lengths.iter().take_while(|&&len| len < path.len()).any(|&len| path[len] == sep && contains(&path[..len]))
            });
        } else {
            for &i in &targets {
                if let Some(rel) = self.rel_of(i) {
                    self.tab_mut().close_branch(&rel, sep, all);
                }
            }
        }
        self.shape_view();
        self.fold_tree(targets.first().copied(), before);
        self.reveal_focus(false);
    }

    pub(super) fn tree_toggle_row(&mut self, row: usize, all: bool) {
        let Some(i) = self.tab().view.as_ref().and_then(|v| v.rows().get(row).copied()) else { return };
        let Some(rel) = self.rel_of(i) else { return };
        let (before, sep) = (self.shown_rows(), self.tab().view.as_ref().map_or(b'\\', |v| v.separator()));
        if self.tab().open_paths().contains(&rel) {
            self.tab_mut().close_branch(&rel, sep, all);
        } else {
            self.expand(vec![rel], if all { Expansion::Recursive } else { Expansion::Open });
        }
        self.shape_view();
        self.fold_tree(Some(i), before);
    }

    pub(super) fn tree_key(&mut self, right: bool, m: Mods) -> bool {
        if self.layout.mode != LayoutMode::Tree || m.ctrl || m.alt {
            return false;
        }
        let Some((i, dir)) = self.tab().view.as_ref().and_then(|v| v.focus.filter(|&i| v.is_visible(i)).map(|i| (i, v.listing().entries[i as usize].is_dir()))) else { return false };
        let open = dir && self.is_open_in_tree(i);
        match (right, m.shift) {
            (true, all) if dir && (!open || all) => self.tree_open(all),
            (true, _) => {
                self.tab_mut().move_focus(1, Mods::default());
                self.reveal_focus(false);
            }
            (false, all) if open || (all && dir) => self.tree_close(all),
            (false, all) => {
                if let Some(p) = self.parent_of(i) {
                    let before = self.shown_rows();
                    let rel = self.rel_of(p).filter(|_| all);
                    if let Some(rel) = &rel {
                        let sep = self.tab().view.as_ref().map_or(b'\\', |v| v.separator());
                        self.tab_mut().close_branch(rel, sep, true);
                    }
                    if let Some(v) = &mut self.tab_mut().view {
                        v.clear_selection();
                        v.set_selected(p, true);
                        v.focus = Some(p);
                        v.anchor = Some(p);
                    }
                    if rel.is_some() {
                        self.shape_view();
                        self.fold_tree(Some(p), before);
                    }
                    self.reveal_focus(false);
                }
            }
        }
        true
    }

    pub(super) fn tree_numpad(&mut self, key: Key, m: Mods) -> bool {
        if self.layout.mode != LayoutMode::Tree || self.focus != Focus::List || m.ctrl || m.alt {
            return false;
        }
        let Some((i, dir)) = self.tab().view.as_ref().and_then(|v| v.focus.filter(|&i| v.is_visible(i)).map(|i| (i, v.listing().entries[i as usize].is_dir()))) else { return false };
        let open = dir && self.is_open_in_tree(i);
        let typed = match key {
            Key::NumPlus if dir && !open => {
                self.tree_open(false);
                '+'
            }
            Key::NumMinus if open => {
                self.tree_close(false);
                '-'
            }
            Key::NumStar if dir => {
                self.tree_open(true);
                '*'
            }
            Key::NumPlus => '+',
            Key::NumMinus => '-',
            Key::NumStar => '*',
            _ => return false,
        };
        self.tab_mut().tree.swallow = Some(typed);
        true
    }

    pub(super) fn tree_swallows(&mut self, c: char) -> bool {
        self.tab_mut().tree.swallow.take() == Some(c)
    }

    fn expand(&mut self, roots: Vec<Vec<u8>>, mode: Expansion) {
        let t = self.tab_mut();
        let deep = t.deep_loaded();
        let all = mode != Expansion::Open;
        let single_reply = mode == Expansion::Children && roots.len() == 1;
        let snap = t.view.as_ref().filter(|_| all).map(|v| (v.snap().clone(), v.separator()));
        let mut children = None;
        let mut requests = Vec::new();
        let mut stack: Vec<_> = roots.into_iter().rev().map(|rel| (rel, mode != Expansion::Children)).collect();
        while let Some((rel, open)) = stack.pop() {
            if open && !deep && !t.tree.loaded.contains(&rel) {
                let folder = t.view.as_ref().map_or_else(|| Some(t.view_loc.join(&rel)), |v| branch(v.listing(), &t.view_loc, &rel));
                if let Some(folder) = folder {
                    t.open_branch(rel.clone());
                    requests.push((rel, folder));
                }
                continue;
            }
            if let Some((snap, sep)) = &snap {
                let l = &snap.listing;
                let dirs = l.entries.iter().enumerate().filter(|(_, entry)| entry.is_dir() && entry.attrs & crate::listing::attr::DELETED == 0).map(|(i, _)| i as u32);
                let indices = if single_reply && !open {
                    dirs.filter(|&i| l.folder(i) == rel).collect()
                } else {
                    let kids = children.get_or_insert_with(|| {
                        let mut kids = FxHashMap::<&[u8], Vec<u32>>::default();
                        for i in dirs {
                            let folder = l.folder(i);
                            if !folder.is_empty() {
                                kids.entry(folder).or_default().push(i);
                            }
                        }
                        kids
                    });
                    kids.remove(rel.as_slice()).unwrap_or_default()
                };
                for i in indices.into_iter().rev() {
                    let mut child = Vec::with_capacity(rel.len() + 1 + l.name(i).len());
                    rel_path(l, i, *sep, &mut child);
                    stack.push((child, true));
                }
            }
            if open {
                t.open_branch(rel);
            }
        }
        if requests.is_empty() {
            return;
        }
        let mut wanted: FxHashSet<_> = requests.iter().map(|(rel, _)| rel.as_slice()).collect();
        for probe in &mut t.tree.probes {
            if wanted.remove(probe.rel.as_slice()) {
                probe.all |= all;
            }
        }
        for (rel, loc) in requests.iter().filter(|(rel, _)| wanted.remove(rel.as_slice())) {
            let gen = self.gen();
            let t = self.tab_mut();
            let probe = Probe { rel: rel.clone(), gen, slot: Arc::default(), cancel: GenToken::default(), all };
            probe.cancel.set(gen);
            let req = ProviderRequest::List { tab: 0, gen, path: loc.path().clone(), view: t.flat_spec(), case: self.case, out: probe.slot.clone(), cancel: probe.cancel.clone() };
            self.tab_mut().tree.probes.push(probe);
            self.effects.push(Effect::Provider { provider: loc.provider(), req });
        }
    }

    pub(super) fn reopen_tree(&mut self, k: usize) {
        let t = &self.tabs.items[k];
        if k != self.tabs.cur || t.mode != LayoutMode::Tree || t.view.as_ref().is_none_or(|v| !v.snap().done) {
            return;
        }
        let mut open: Vec<Vec<u8>> = self.tabs.items[k].open_paths().iter().cloned().collect();
        open.sort_unstable_by_key(|r| r.len());
        self.expand(open, Expansion::Open);
        let t = &mut self.tabs.items[k];
        if t.tree.probes.is_empty() {
            t.settle_awaited();
        }
    }

    pub(super) fn poll_tree(&mut self) -> bool {
        let mut changed = false;
        let before = self.shown_rows();
        let limit = if self.tab().tree.awaited.is_some() { self.max_scroll() } else { 0.0 };
        for k in 0..self.tabs.items.len() {
            let t = &mut self.tabs.items[k];
            if t.view.as_ref().is_none_or(|v| !v.snap().done) {
                continue;
            }
            if t.deep_loaded() {
                let nested = t.tree.probes.iter().filter(|p| p.all).map(|p| p.rel.clone()).collect::<Vec<_>>();
                t.tree.drop_probes();
                if k == self.tabs.cur && !nested.is_empty() {
                    self.expand(nested, Expansion::Children);
                    self.tabs.items[k].apply_shape();
                    changed = true;
                }
                continue;
            }
            let mut done = Vec::new();
            t.tree.probes.retain(|p| match p.slot.take().filter(|s| s.gen == p.gen && s.done) {
                Some(snap) => {
                    done.push((p.rel.clone(), snap, p.all));
                    false
                }
                None => true,
            });
            if done.is_empty() {
                continue;
            }
            if let Some(v) = &mut t.view {
                v.graft_many(done.iter().map(|(rel, snap, _)| (rel.as_slice(), &snap.listing)));
            }
            let wanted = t.tree.awaited.as_ref().map(|a| (a.intent, a.scroll));
            t.settle_awaited();
            if let Some((intent, scroll)) = wanted.filter(|_| k == self.tabs.cur) {
                let kept = t.view.as_ref().is_some_and(|v| v.intent() == intent);
                if kept && (t.scroll_target == scroll || t.scroll_target == scroll.min(limit)) {
                    (t.scroll, t.scroll_target) = (scroll, scroll);
                }
            }
            let mut recursive = Vec::new();
            for (rel, snap, all) in done {
                if snap.error.is_some() && snap.listing.is_empty() {
                    continue;
                }
                if all && k == self.tabs.cur {
                    recursive.push(rel.clone());
                }
                t.tree.loaded.insert(rel);
            }
            if k == self.tabs.cur {
                changed = true;
                if !recursive.is_empty() {
                    let open = t.open_paths().len();
                    self.expand(recursive, Expansion::Children);
                    let t = &mut self.tabs.items[k];
                    if t.open_paths().len() != open {
                        t.apply_shape();
                    }
                }
            }
        }
        if changed {
            self.compute_dir_sizes();
            self.layout();
            let parent = self.tab_mut().motion.fold_parent.take();
            self.fold_tree(parent, before);
        }
        changed
    }

    pub(super) fn toggle_subfolders(&mut self) {
        if !self.tab().lists_subfolders() {
            if self.current_location().path().is_file_system() {
                self.open_folder_search();
            }
            return;
        }
        let on = !self.tab().deep();
        self.tab_mut().deep_search = None;
        self.change_view(|t| t.subfolders = on);
        if self.tab().loading.is_some() || on && !self.tab().deep_loaded() {
            self.reload_from_top();
        }
        self.shape_view();
    }

    pub(super) fn search_subfolders(&mut self) {
        if !self.subfolders_searchable() {
            return self.open_folder_search();
        }
        if !self.tab().deep() {
            self.tab_mut().deep_search = Some(self.current_location().clone());
            self.reload_from_top();
            self.shape_view();
        }
        self.open_filter();
    }

    pub(super) fn leave_subfolder_search(&mut self) {
        if self.tab_mut().deep_search.take().is_none() {
            return;
        }
        let k = self.tabs.cur;
        self.sync_spec(k);
        let t = self.tab_mut();
        if t.loading.is_some() {
            self.reload_from_top();
        } else if let Some(v) = &mut t.view {
            v.drop_nested();
            if v.snap().view != t.view_spec {
                self.resort(k);
            }
        }
        self.shape_view();
    }

    fn reload_from_top(&mut self) {
        let (k, t) = (self.tabs.cur, self.tab_mut());
        let mut kept = t.keep_place();
        let shown = t.view.as_ref().filter(|_| t.view_loc == *t.history.current());
        let select = kept.select.or_else(|| shown.and_then(|v| Some(v.listing().key(v.focus?))));
        if let Some(place) = &mut kept.restore {
            (place.scroll, place.scroll_target) = (0.0, 0.0);
        }
        self.load_tab_restored(k, select, kept.restore, std::time::Instant::now());
        if let Some(l) = &mut self.tabs.items[k].loading {
            l.properties = kept.properties;
        }
    }

    pub(super) fn toggle_kind(&mut self, dirs: bool) {
        self.change_view(|t| {
            let v = &mut t.view_spec;
            if dirs {
                v.hide_dirs = !v.hide_dirs;
            } else {
                v.hide_files = !v.hide_files;
            }
        });
    }
}

fn rel_len(l: &crate::Listing, i: u32) -> usize {
    let folder = l.folder(i);
    folder.len() + usize::from(!folder.is_empty()) + l.name(i).len()
}

fn parent_parts(folder: &[u8], sep: u8) -> (&[u8], &[u8]) {
    match folder.iter().rposition(|&b| b == sep) {
        Some(k) => (&folder[..k], &folder[k + 1..]),
        None => (&[], folder),
    }
}

#[cfg(test)]
#[path = "../../test/ui/tree.rs"]
mod tests;
