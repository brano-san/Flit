use crate::Job;
use flit_core::provider::{FileOp, Stage};
use flit_core::FsPath;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub(crate) const QUEUE_POLL: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(crate) struct OperationPaths {
    reads: Vec<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    done: Arc<AtomicBool>,
}

fn path_key(path: &FsPath) -> Vec<u8> {
    let mut key = Vec::with_capacity(path.as_bytes().len() + 1);
    key.extend_from_slice(path.as_bytes());
    if !path.case_sensitive() {
        key.make_ascii_lowercase();
    }
    if !path.is_root() {
        key.push(path.sep());
    }
    key
}

fn overlap(mut a: &[Vec<u8>], mut b: &[Vec<u8>]) -> bool {
    while let ([left, more_left @ ..], [right, more_right @ ..]) = (a, b) {
        if left.starts_with(right) || right.starts_with(left) {
            return true;
        }
        if left < right {
            a = more_left;
        } else {
            b = more_right;
        }
    }
    false
}

impl OperationPaths {
    fn add(&mut self, op: &FileOp) {
        if let FileOp::Copy { items, dest } = op {
            self.reads.extend(items.iter().map(path_key));
            self.writes.push(path_key(dest));
            return;
        }
        let paths = std::cell::RefCell::new(&mut self.writes);
        op.all_paths(|path| {
            paths.borrow_mut().push(path_key(path));
            true
        });
        let FileOp::Rename { item, name } = op else { return };
        if let Some(parent) = item.parent() {
            self.writes.push(path_key(&parent.join(name)));
        }
    }

    fn conflicts(&self, other: &Self) -> bool {
        overlap(&self.writes, &other.writes) || overlap(&self.writes, &other.reads) || overlap(&self.reads, &other.writes)
    }
}

#[derive(Default)]
pub struct PathQueue {
    pub(crate) active: AtomicUsize,
    pub(crate) pending: Mutex<Vec<Arc<OperationPaths>>>,
    freed: Condvar,
}

pub struct ActiveOp {
    queue: Arc<PathQueue>,
}

pub struct PathTurn {
    active: ActiveOp,
    paths: Arc<OperationPaths>,
    blockers: Vec<Arc<AtomicBool>>,
}

impl PathQueue {
    pub fn accept(self: &Arc<Self>) -> ActiveOp {
        self.active.fetch_add(1, Ordering::AcqRel);
        ActiveOp { queue: self.clone() }
    }
}

impl Drop for ActiveOp {
    fn drop(&mut self) {
        self.queue.active.fetch_sub(1, Ordering::AcqRel);
    }
}

impl ActiveOp {
    pub fn reserve(self, op: &FileOp, job: &Job) -> (PathTurn, bool) {
        let mut paths = OperationPaths::default();
        if let Some(replay) = job.ctl().replay() {
            for step in &replay.steps {
                paths.add(step);
            }
            paths.reads.extend(replay.checks.iter().map(|(path, _)| path_key(path)));
        } else {
            paths.add(op);
        }
        paths.reads.sort_unstable();
        paths.writes.sort_unstable();
        let paths = Arc::new(paths);
        let earlier = {
            let mut pending = self.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            let earlier = pending.clone();
            pending.push(paths.clone());
            earlier
        };
        let blockers = earlier.iter().filter(|other| paths.conflicts(other)).map(|other| other.done.clone()).collect();
        let turn = PathTurn { active: self, paths, blockers };
        let blocked = turn.blocked();
        (turn, blocked)
    }
}

impl PathTurn {
    pub(crate) fn blocked(&self) -> bool {
        self.blockers.iter().any(|done| !done.load(Ordering::Acquire))
    }

    pub fn wait(&self, job: &Job) -> bool {
        let mut pending = self.active.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if job.cancelled() {
                return false;
            }
            if !self.blocked() {
                return true;
            }
            if job.progress().stage != Stage::Queued {
                drop(pending);
                job.update(|p| p.stage = Stage::Queued);
                pending = self.active.queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            } else {
                pending = self.active.queue.freed.wait_timeout(pending, QUEUE_POLL).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
    }
}

impl Drop for PathTurn {
    fn drop(&mut self) {
        self.paths.done.store(true, Ordering::Release);
        self.active.queue.pending.lock().unwrap_or_else(|e| e.into_inner()).retain(|paths| !Arc::ptr_eq(paths, &self.paths));
        self.active.queue.freed.notify_all();
    }
}
