use crate::archive::ArchiveOp;
use crate::i18n::S;
use crate::location::ProviderId;
use crate::path::{FsPath, PathKind};
use crate::path_index::PathIndex;
use crate::provider::{AccessChange, FileOp, OpReport};
use std::collections::{HashMap, HashSet};

const DEPTH: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Run(FileOp),
    Refuse(&'static str),
    Checked(Replay),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Replay {
    pub steps: Vec<FileOp>,
    pub checks: Vec<(FsPath, Option<Stamp>)>,
    pub recheck_tree: bool,
    pub captured_ns: Option<i128>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stamp {
    pub size: u64,
    pub modified: i128,
    pub device: u64,
    pub file: u64,
    pub access: Option<crate::provider::Access>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub replaced: Vec<(FsPath, Option<FsPath>)>,
    pub checked: Option<Step>,
    pub unverified: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Fresh,
    Undo,
    Redo,
}

pub fn path_key(path: &FsPath) -> Vec<u8> {
    if path.case_sensitive() {
        path.as_bytes().to_vec()
    } else {
        path.as_bytes().to_ascii_lowercase()
    }
}

pub fn check_paths(steps: &[FileOp]) -> Option<Vec<(FsPath, bool)>> {
    let mut seen = HashSet::new();
    let mut checks = Vec::new();
    let mut add = |path: &FsPath, exists| {
        if seen.insert(path_key(path)) {
            checks.push((path.clone(), exists));
        }
    };
    for step in steps {
        match step {
            FileOp::MoveTo(pairs) | FileOp::Restore(pairs) => {
                for (from, to) in pairs {
                    add(from, true);
                    if !to.same_in_any_case(from) {
                        add(to, false);
                    }
                }
            }
            FileOp::Rename { item, name } => {
                add(item, true);
                if let Some(parent) = item.parent() {
                    let target = parent.join(name);
                    if !target.same_in_any_case(item) {
                        add(&target, false);
                    }
                }
            }
            FileOp::Trash(paths) | FileOp::Delete(paths) => paths.iter().for_each(|p| add(p, true)),
            FileOp::Access(changes) => changes.iter().for_each(|c| add(&c.item, true)),
            _ => return None,
        }
    }
    Some(checks)
}

pub fn inverse(report: &OpReport) -> Option<Step> {
    if let Some(step) = &report.undo.checked {
        return Some(step.clone());
    }
    let mut steps = inverse_ops(report)?;
    if steps.len() == 1 {
        return steps.pop();
    }
    Some(Step::Checked(Replay {
        steps: steps
            .into_iter()
            .filter_map(|step| match step {
                Step::Run(op) => Some(op),
                _ => None,
            })
            .collect(),
        checks: Vec::new(),
        recheck_tree: false,
        captured_ns: None,
    }))
}

pub fn inverse_ops(report: &OpReport) -> Option<Vec<Step>> {
    let items = &report.items;
    if items.is_empty() {
        return None;
    }
    if report.undo.replaced.iter().any(|(_, backup)| backup.is_none()) {
        return Some(vec![Step::Refuse(S::ErrorsOpsUndoBackup.en())]);
    }
    if report.undo.unverified {
        return Some(vec![Step::Refuse(S::ErrorsOpsUndoSystem.en())]);
    }
    if !report.undo.replaced.is_empty() {
        let mut matched: HashMap<_, _> = report.undo.replaced.iter().map(|(target, _)| (path_key(target), false)).collect();
        for (_, to) in items {
            if let Some(seen) = matched.get_mut(&path_key(to)) {
                if std::mem::replace(seen, true) {
                    return Some(vec![Step::Refuse(S::ErrorsOpsUndoUnavailable.en())]);
                }
            }
        }
    }
    let created = || FileOp::Trash(items.iter().map(|(_, to)| to.clone()).collect());
    let mut steps = vec![Step::Run(match &report.op {
        FileOp::Archive(ArchiveOp::Open { .. }) => return None,
        FileOp::LinkAs { .. } => FileOp::Delete(items.iter().map(|(_, to)| to.clone()).collect()),
        FileOp::Link { .. } if items.iter().all(|(_, to)| to.kind() == PathKind::Unix) => FileOp::Delete(items.iter().map(|(_, to)| to.clone()).collect()),
        FileOp::Copy { .. } | FileOp::Link { .. } | FileOp::NewFolder { .. } | FileOp::NewFile { .. } | FileOp::Restore(_) | FileOp::Archive(_) => created(),
        FileOp::Segments { .. } => created(),
        FileOp::Dedup { keep, backups, .. } => {
            if backups.is_empty() {
                return None;
            }
            FileOp::RestoreDedup { keep: keep.clone(), backups: backups.clone() }
        }
        FileOp::RestoreDedup { keep, .. } => FileOp::Dedup { keep: keep.clone(), candidates: items.iter().map(|(_, to)| to.clone()).collect(), backups: Vec::new() },
        FileOp::Move { .. } | FileOp::MoveTo(_) | FileOp::Flatten(_) => FileOp::MoveTo(items.iter().rev().map(|(from, to)| (to.clone(), from.clone())).collect()),
        FileOp::Rename { .. } => {
            let (old, new) = &items[0];
            FileOp::Rename { item: new.clone(), name: old.file_name().to_vec() }
        }
        FileOp::Trash(_) => {
            let recycled: Vec<_> = items.iter().filter(|(from, to)| from != to).map(|(from, to)| (to.clone(), from.clone())).collect();
            if recycled.is_empty() {
                return Some(vec![Step::Refuse(S::ErrorsOpsNotRecycled.en())]);
            }
            FileOp::Restore(recycled)
        }
        FileOp::Access(changes) => FileOp::Access(changes.iter().rev().map(|c| AccessChange { item: c.item.clone(), from: c.to, to: c.from }).collect()),
        FileOp::Paste { .. }
        | FileOp::PasteLink { .. }
        | FileOp::PasteLinkAs { .. }
        | FileOp::NewStream { .. }
        | FileOp::Delete(_)
        | FileOp::Purge(_)
        | FileOp::EmptyBin
        | FileOp::FolderIcon { .. }
        | FileOp::InstallFonts(_)
        | FileOp::LockScreen(_)
        | FileOp::SetAccess { .. }
        | FileOp::SetAttributes { .. }
        | FileOp::PasteDropped { .. }
        | FileOp::GrantAccess(_) => return None,
    })];
    if !report.undo.replaced.is_empty() {
        let restore = report.undo.replaced.iter().filter_map(|(to, backup)| Some((backup.clone()?, to.clone()))).collect();
        steps.push(Step::Run(FileOp::Restore(restore)));
    }
    Some(steps)
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: u64,
    pub provider: ProviderId,
    label: S,
    pub example: FsPath,
    pub step: Step,
    paths: Paths,
}

#[derive(Clone, Debug)]
enum Paths {
    InStep,
    TargetsInStep { sources: Vec<FsPath> },
    Own(Vec<FsPath>),
}

#[derive(Default, Debug)]
pub struct Journal {
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    current: Option<(Origin, usize, Entry)>,
    id: u64,
}

impl Journal {
    pub fn record(&mut self, origin: Origin, provider: ProviderId, report: &OpReport) -> Option<u64> {
        let Some(step) = inverse(report) else {
            if origin != Origin::Fresh {
                self.retry();
            }
            return None;
        };
        let entry = match self.current.take_if(|_| origin != Origin::Fresh) {
            Some((from, at, mut entry)) => {
                if let Some(rest) = entry.rest(&report.items) {
                    self.id += 1;
                    let rest = Entry { id: self.id, ..rest };
                    if let Some(stack) = self.stack_mut(from) {
                        stack.insert(at.min(stack.len()), rest);
                    }
                }
                entry.replace_step(step);
                entry
            }
            None => {
                self.id += 1;
                let paths = Paths::of(&report.items, &step);
                Entry { id: self.id, provider, label: operation_label(&report.op), example: report.items[0].0.clone(), step, paths }
            }
        };
        let stack = match origin {
            Origin::Fresh => {
                self.redo.clear();
                &mut self.undo
            }
            Origin::Undo => &mut self.redo,
            Origin::Redo => &mut self.undo,
        };
        let id = entry.id;
        stack.push(entry);
        if stack.len() > DEPTH {
            stack.remove(0);
        }
        Some(id)
    }

    pub fn entries(&self, origin: Origin) -> &[Entry] {
        match origin {
            Origin::Undo => &self.undo,
            Origin::Redo => &self.redo,
            Origin::Fresh => &[],
        }
    }

    pub fn running(&self) -> bool {
        self.current.is_some()
    }

    pub fn blockers(&self, origin: Origin, id: u64) -> Vec<u64> {
        let entries = self.entries(origin);
        let Some(at) = entries.iter().position(|entry| entry.id == id) else { return Vec::new() };
        blockers_of(&entries[at..], &overlaps(&entries[at..]), 0)
    }

    pub fn all_blockers(&self, origin: Origin) -> Vec<Vec<u64>> {
        let entries = self.entries(origin);
        let met = overlaps(entries);
        (0..entries.len()).map(|at| blockers_of(entries, &met, at)).collect()
    }

    pub fn begin(&mut self, origin: Origin, id: Option<u64>) -> Option<(ProviderId, Step)> {
        if self.running() {
            return None;
        }
        let stack = self.stack_mut(origin)?;
        let at = match id {
            Some(id) => stack.iter().position(|entry| entry.id == id)?,
            None => stack.len().checked_sub(1)?,
        };
        let entry = &stack[at];
        let step = (entry.provider.clone(), entry.step.clone());
        if !matches!(step.1, Step::Refuse(_)) {
            let entry = stack.remove(at);
            self.current = Some((origin, at, entry));
        } else if id.is_none() {
            stack.remove(at);
        }
        Some(step)
    }

    fn stack_mut(&mut self, origin: Origin) -> Option<&mut Vec<Entry>> {
        match origin {
            Origin::Undo => Some(&mut self.undo),
            Origin::Redo => Some(&mut self.redo),
            Origin::Fresh => None,
        }
    }

    pub fn retry(&mut self) {
        if let Some((origin, at, entry)) = self.current.take() {
            if let Some(stack) = self.stack_mut(origin) {
                stack.insert(at.min(stack.len()), entry);
            }
        }
    }

    #[cfg(test)]
    fn take(&mut self, origin: Origin) -> Option<(ProviderId, Step)> {
        let entry = self.stack_mut(origin)?.pop()?;
        Some((entry.provider, entry.step))
    }

    pub fn depth(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }
}

impl Entry {
    pub fn label(&self) -> String {
        format!("{} · {}", self.label.t(), self.example.display())
    }

    fn paths(&self) -> impl Iterator<Item = &FsPath> {
        let (own, targets, pairs) = match &self.paths {
            Paths::InStep => (&[][..], &[][..], pairs_in(&self.step)),
            Paths::TargetsInStep { sources } => (&sources[..], removed_by(&self.step), &[][..]),
            Paths::Own(paths) => (&paths[..], &[][..], &[][..]),
        };
        own.iter().chain(targets).chain(pairs.iter().map(|(a, _)| a)).chain(pairs.iter().map(|(_, b)| b))
    }

    fn rest(&self, done: &[(FsPath, FsPath)]) -> Option<Entry> {
        let op = match &self.step {
            Step::Run(op) => op,
            Step::Checked(Replay { steps, .. }) if steps.len() == 1 => &steps[0],
            _ => return None,
        };
        let targets = matches!(op, FileOp::Dedup { .. } | FileOp::RestoreDedup { .. });
        let done: Vec<&FsPath> = done.iter().map(|(from, to)| if targets { to } else { from }).collect();
        let (op, example, paths) = match op {
            FileOp::MoveTo(pairs) => {
                let rest = unfinished(pairs, &done, |(from, _)| from)?;
                (FileOp::MoveTo(rest.clone()), rest[0].1.clone(), Paths::InStep)
            }
            FileOp::Restore(pairs) => {
                let rest = unfinished(pairs, &done, |(from, _)| from)?;
                (FileOp::Restore(rest.clone()), rest[0].1.clone(), Paths::InStep)
            }
            FileOp::Trash(paths) => {
                let rest = unfinished(paths, &done, |path| path)?;
                (FileOp::Trash(rest.clone()), rest[0].clone(), Paths::TargetsInStep { sources: Vec::new() })
            }
            FileOp::Access(changes) => {
                let rest = unfinished(changes, &done, |change| &change.item)?;
                let paths = rest.iter().map(|change| change.item.clone()).collect();
                (FileOp::Access(rest.clone()), rest[0].item.clone(), Paths::Own(paths))
            }
            FileOp::Dedup { keep, candidates, .. } => {
                let rest = unfinished(candidates, &done, |path| path)?;
                let paths = rest.iter().chain([keep]).cloned().collect();
                let example = rest[0].clone();
                (FileOp::Dedup { keep: keep.clone(), candidates: rest, backups: Vec::new() }, example, Paths::Own(paths))
            }
            FileOp::RestoreDedup { keep, backups } => {
                let rest = unfinished(backups, &done, |backup| &backup.target)?;
                let paths = rest.iter().map(|backup| backup.target.clone()).chain([keep.clone()]).collect();
                let example = rest[0].target.clone();
                (FileOp::RestoreDedup { keep: keep.clone(), backups: rest }, example, Paths::Own(paths))
            }
            _ => return None,
        };
        let step = match &self.step {
            Step::Checked(replay) => {
                let stamps: HashMap<_, _> = replay.checks.iter().map(|(path, stamp)| (path_key(path), *stamp)).collect();
                let paths = check_paths(std::slice::from_ref(&op))?.into_iter();
                let checks = paths.filter_map(|(path, exists)| {
                    let known = *stamps.get(&path_key(&path))?;
                    (!exists || known.is_some()).then_some((path, known.filter(|_| exists)))
                });
                Step::Checked(Replay { checks: checks.collect(), steps: vec![op], recheck_tree: replay.recheck_tree, captured_ns: replay.captured_ns })
            }
            _ => Step::Run(op),
        };
        Some(Entry { step, example, paths, ..self.clone() })
    }

    fn replace_step(&mut self, step: Step) {
        let kept = match &self.paths {
            Paths::InStep => same_pairs(pairs_in(&self.step), pairs_in(&step)),
            Paths::TargetsInStep { .. } => false,
            Paths::Own(_) => true,
        };
        if !kept {
            self.paths = Paths::Own(self.paths().cloned().collect());
        }
        self.step = step;
    }
}

impl Paths {
    fn of(items: &[(FsPath, FsPath)], step: &Step) -> Self {
        if same_pairs(items, pairs_in(step)) {
            return Self::InStep;
        }
        let sources = items.iter().map(|(from, _)| from.clone());
        if items.iter().map(|(_, to)| to).eq(removed_by(step)) {
            return Self::TargetsInStep { sources: sources.collect() };
        }
        Self::Own(sources.chain(items.iter().map(|(_, to)| to.clone())).collect())
    }
}

fn unfinished<T: Clone>(all: &[T], done: &[&FsPath], source: impl Fn(&T) -> &FsPath) -> Option<Vec<T>> {
    let mut index = PathIndex::default();
    for (n, item) in all.iter().enumerate() {
        index.at(source(item)).push(n);
    }
    let mut untouched = vec![true; all.len()];
    for path in done {
        let mut whole = index.equal(path).peekable();
        if whole.peek().is_some() {
            whole.for_each(|n| untouched[n] = false);
        } else {
            index.above(path).for_each(|n| untouched[n] = false);
        }
    }
    let rest: Vec<T> = all.iter().zip(untouched).filter(|(_, left)| *left).map(|(item, _)| item.clone()).collect();
    (!rest.is_empty() && rest.len() < all.len()).then_some(rest)
}

fn first_op(step: &Step) -> Option<&FileOp> {
    match step {
        Step::Run(op) => Some(op),
        Step::Checked(replay) => replay.steps.first(),
        Step::Refuse(_) => None,
    }
}

fn pairs_in(step: &Step) -> &[(FsPath, FsPath)] {
    match first_op(step) {
        Some(FileOp::MoveTo(pairs) | FileOp::Restore(pairs)) => pairs,
        _ => &[],
    }
}

fn removed_by(step: &Step) -> &[FsPath] {
    match first_op(step) {
        Some(FileOp::Trash(paths) | FileOp::Delete(paths)) => paths,
        _ => &[],
    }
}

fn same_pairs(a: &[(FsPath, FsPath)], b: &[(FsPath, FsPath)]) -> bool {
    let swapped = |((a, b), (c, d)): (&(FsPath, FsPath), &(FsPath, FsPath))| a == d && b == c;
    a.len() == b.len() && (a.iter().zip(b.iter().rev()).all(swapped) || a.iter().zip(b).all(swapped))
}

fn overlaps(entries: &[Entry]) -> Vec<Vec<bool>> {
    let mut met: Vec<_> = (0..entries.len()).map(|later| vec![false; later]).collect();
    if entries.len() < 2 {
        return met;
    }
    let mut mark = |a: usize, b: usize| {
        if a != b && entries[a].provider == entries[b].provider {
            met[a.max(b)][a.min(b)] = true;
        }
    };
    let mut index = PathIndex::default();
    for (n, entry) in entries.iter().enumerate() {
        for path in entry.paths() {
            let holders = index.at(path);
            if holders.last() != Some(&n) {
                holders.iter().for_each(|&earlier| mark(earlier, n));
                holders.push(n);
            }
        }
    }
    for (n, entry) in entries.iter().enumerate() {
        let mut last: Option<&FsPath> = None;
        for path in entry.paths() {
            if !last.is_some_and(|last| last.beside(path)) {
                index.above(path).for_each(|holder| mark(holder, n));
                last = Some(path);
            }
        }
    }
    met
}

fn blockers_of(entries: &[Entry], met: &[Vec<bool>], at: usize) -> Vec<u64> {
    let mut affected = vec![at];
    for (later, met) in met.iter().enumerate().skip(at + 1) {
        if affected.iter().any(|&earlier| met[earlier]) {
            affected.push(later);
        }
    }
    affected[1..].iter().rev().map(|&n| entries[n].id).collect()
}

fn operation_label(op: &FileOp) -> S {
    match op {
        FileOp::Copy { .. } => S::ActionsFileCopy,
        FileOp::Move { .. } | FileOp::MoveTo(_) | FileOp::Flatten(_) => S::UiOpsUndoHistoryMove,
        FileOp::Rename { .. } => S::ActionsFileRename,
        FileOp::Trash(_) => S::ActionsItemTrash,
        FileOp::Restore(_) => S::ActionsBinRestore,
        FileOp::NewFolder { .. } => S::ActionsFileNewFolder,
        FileOp::NewFile { .. } => S::ActionsFileNewFile,
        FileOp::Archive(ArchiveOp::Compress { .. }) => S::ActionsArchiveCompress,
        _ => S::UiOpsUndoHistoryOperation,
    }
}

#[cfg(test)]
#[path = "../test/undo.rs"]
mod tests;
