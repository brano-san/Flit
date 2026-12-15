use crate::path::PathKind;
use crate::{FsPath, Location};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub pinned: Vec<FsPath>,
    pub complete: bool,
}

pub trait QuickAccess {
    fn pinned(&mut self) -> Option<Snapshot>;
    fn tracks(&self, _folder: &FsPath) -> bool {
        true
    }
    fn stamp(&mut self) -> Option<(u64, u128)>;
    fn set_pinned(&mut self, folder: &FsPath, pin: bool) -> bool;
    fn is_dir(&mut self, path: &FsPath) -> bool;
}

impl<T: QuickAccess + ?Sized> QuickAccess for Box<T> {
    fn pinned(&mut self) -> Option<Snapshot> {
        (**self).pinned()
    }
    fn tracks(&self, folder: &FsPath) -> bool {
        (**self).tracks(folder)
    }
    fn stamp(&mut self) -> Option<(u64, u128)> {
        (**self).stamp()
    }
    fn set_pinned(&mut self, folder: &FsPath, pin: bool) -> bool {
        (**self).set_pinned(folder, pin)
    }
    fn is_dir(&mut self, path: &FsPath) -> bool {
        (**self).is_dir(path)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PinsDiff {
    pub added: Vec<Location>,
    pub removed: Vec<Location>,
}

impl PinsDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub added: Vec<FsPath>,
    pub removed: Vec<FsPath>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

pub fn eligible(loc: &Location) -> Option<FsPath> {
    loc.to_windows().filter(|p| p.kind() == PathKind::Drive)
}

fn same(a: &FsPath, b: &FsPath) -> bool {
    a.same(b) || a.display().to_lowercase() == b.display().to_lowercase()
}

fn has(list: &[FsPath], p: &FsPath) -> bool {
    list.iter().any(|x| same(x, p))
}

fn listed(list: &[Location], loc: &Location) -> bool {
    match eligible(loc) {
        Some(p) => list.iter().filter_map(eligible).any(|x| same(&x, &p)),
        None => list.contains(loc),
    }
}

pub fn pins_diff(old: &[Location], new: &[Location]) -> PinsDiff {
    let mut diff = PinsDiff::default();
    for l in new {
        if !listed(old, l) && !listed(&diff.added, l) {
            diff.added.push(l.clone());
        }
    }
    for l in old {
        if !listed(new, l) && !listed(&diff.removed, l) {
            diff.removed.push(l.clone());
        }
    }
    diff
}

pub fn apply_incoming(flit: &[Location], change: &Change) -> Option<Vec<Location>> {
    let mut out: Vec<Location> = flit.iter().filter(|l| !eligible(l).is_some_and(|p| has(&change.removed, &p))).cloned().collect();
    for p in &change.added {
        let loc = Location::from_local(p.clone());
        if eligible(&loc).is_some() && !listed(&out, &loc) {
            out.push(loc);
        }
    }
    (out != flit).then_some(out)
}

fn folders(list: &[FsPath]) -> Vec<FsPath> {
    let mut out: Vec<FsPath> = Vec::new();
    for p in list {
        if eligible(&Location::from_local(p.clone())).is_some() && !has(&out, p) {
            out.push(p.clone());
        }
    }
    out
}

pub const HOLD_POLLS: u32 = 3;

enum Pins {
    Disabled,
    Waiting,
    Known { folders: Vec<FsPath>, stamp: Option<(u64, u128)> },
}

pub struct QuickSync<Q: QuickAccess> {
    quick: Q,
    pins: Pins,
    held: Vec<(FsPath, bool, u32)>,
}

impl<Q: QuickAccess> QuickSync<Q> {
    pub fn new(quick: Q) -> Self {
        Self { quick, pins: Pins::Disabled, held: Vec::new() }
    }

    pub fn enabled(&self) -> bool {
        !matches!(self.pins, Pins::Disabled)
    }

    pub fn quick(&self) -> &Q {
        &self.quick
    }

    fn settle(&self, mut now: Vec<FsPath>) -> Vec<FsPath> {
        for (p, pin, _) in &self.held {
            if *pin && !has(&now, p) {
                now.push(p.clone());
            } else if !*pin {
                now.retain(|x| !same(x, p));
            }
        }
        now
    }

    fn reread(&mut self, fallback: Pins) {
        let stamp = self.quick.stamp();
        self.pins = match self.quick.pinned() {
            Some(snap) => Pins::Known { folders: self.settle(folders(&snap.pinned)), stamp },
            None => match fallback {
                Pins::Known { folders, .. } => Pins::Known { folders: self.settle(folders), stamp: None },
                state => state,
            },
        };
    }

    fn hold(&mut self, p: FsPath, pin: bool) {
        self.held.retain(|(x, _, _)| !same(x, &p));
        if self.quick.tracks(&p) {
            self.held.push((p, pin, HOLD_POLLS));
        }
    }

    pub fn resume(&mut self) {
        self.reread(Pins::Waiting);
    }

    pub fn enable(&mut self, flit: &[Location]) -> Change {
        let Some(snapshot) = self.quick.pinned() else {
            self.pins = Pins::Waiting;
            return Change::default();
        };
        let quick = self.settle(folders(&snapshot.pinned));
        for p in flit.iter().filter_map(eligible) {
            if !has(&quick, &p) && self.quick.is_dir(&p) {
                if self.quick.set_pinned(&p, true) {
                    self.hold(p, true);
                } else {
                    tracing::info!("cannot pin {} to Quick access", p.display());
                }
            }
        }
        let added: Vec<FsPath> = quick.iter().filter(|p| !flit.iter().filter_map(eligible).any(|f| same(&f, p))).cloned().collect();
        self.reread(Pins::Known { folders: quick, stamp: None });
        Change { added, removed: Vec::new() }
    }

    pub fn disable(&mut self) {
        self.pins = Pins::Disabled;
        self.held.clear();
    }

    pub fn flit_changed(&mut self, old: &[Location], new: &[Location]) {
        if !self.enabled() {
            return;
        }
        let diff = pins_diff(old, new);
        let mut touched = false;
        for (changes, pin) in [(diff.added, true), (diff.removed, false)] {
            for p in changes.iter().filter_map(eligible) {
                let present = matches!(&self.pins, Pins::Known { folders, .. } if has(folders, &p));
                if present != pin && self.quick.is_dir(&p) {
                    touched = true;
                    if self.quick.set_pinned(&p, pin) {
                        self.hold(p, pin);
                    }
                }
            }
        }
        if touched {
            let previous = std::mem::replace(&mut self.pins, Pins::Waiting);
            self.reread(previous);
        }
    }

    pub fn poll(&mut self) -> Option<Change> {
        if !self.enabled() {
            return None;
        }
        let held = self.held.len();
        self.held.retain_mut(|(_, _, left)| {
            *left -= 1;
            *left > 0
        });
        let stamp = self.quick.stamp();
        if self.held.len() == held && stamp.is_some() && matches!(self.pins, Pins::Known { stamp: old, .. } if stamp == old) {
            return None;
        }
        let Some(snap) = self.quick.pinned() else {
            if let Pins::Known { stamp, .. } = &mut self.pins {
                *stamp = None;
            }
            return None;
        };
        let now = self.settle(folders(&snap.pinned));
        let Pins::Known { folders: known, .. } = &self.pins else {
            self.pins = Pins::Known { folders: now, stamp };
            return None;
        };
        let added: Vec<FsPath> = now.iter().filter(|p| !has(known, p)).cloned().collect();
        let missing: Vec<FsPath> = known.iter().filter(|p| !has(&now, p)).cloned().collect();
        let removed: Vec<FsPath> = missing.iter().filter(|p| self.quick.is_dir(p)).cloned().collect();
        let unavailable: Vec<FsPath> = missing.iter().filter(|p| !has(&removed, p)).cloned().collect();
        let reset = stamp.is_none() || (now.is_empty() && !known.is_empty()) || removed.len() > 1 || (known.len() > 2 && missing.len() * 2 > known.len());
        if reset {
            tracing::info!("Quick access lost {} of {} pinned folders at once; Flit keeps its bookmarks", missing.len(), known.len());
            self.pins = Pins::Known { folders: now.into_iter().chain(unavailable).collect(), stamp };
            return None;
        }
        let (removed, kept) = if snap.complete { (removed, unavailable) } else { (Vec::new(), missing) };
        self.pins = Pins::Known { folders: now.into_iter().chain(kept).collect(), stamp };
        let change = Change { added, removed };
        (!change.is_empty()).then_some(change)
    }
}

#[cfg(test)]
#[path = "../test/quick_sync.rs"]
mod tests;
