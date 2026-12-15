use crate::Job;
use flit_core::FsPath;

pub type Pairs = Vec<(FsPath, FsPath)>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Copy,
    Move,
    Across,
}

pub enum Outcome {
    Whole(FsPath),
    Part(Pairs),
    Nothing,
}

impl Outcome {
    pub fn record(self, from: FsPath, done: &mut Pairs) {
        match self {
            Self::Whole(to) => done.push((from, to)),
            Self::Part(v) => done.extend(v),
            Self::Nothing => {}
        }
    }

    pub fn record_group(self, from: &FsPath, done: &mut Pairs, job: &Job) -> Pairs {
        match self {
            Self::Whole(to) => {
                let companions = job.companion_targets(from, &to);
                done.push((from.clone(), to));
                companions
            }
            Self::Part(v) => {
                done.extend(v);
                Vec::new()
            }
            Self::Nothing => Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct Children {
    done: Pairs,
    incomplete: bool,
}

impl Children {
    pub fn skip(&mut self) {
        self.incomplete = true;
    }

    pub fn add(&mut self, from: FsPath, result: Outcome) {
        self.incomplete |= !matches!(result, Outcome::Whole(_));
        result.record(from, &mut self.done);
    }

    pub fn placed(self, mode: Mode, dst: FsPath, remove_source: impl FnOnce() -> bool) -> Outcome {
        if mode == Mode::Copy || (!self.incomplete && remove_source()) {
            Outcome::Whole(dst)
        } else {
            Outcome::Part(self.done)
        }
    }

    pub fn merged(self, mode: Mode, remove_source: impl FnOnce()) -> Outcome {
        if mode != Mode::Copy && !self.incomplete {
            remove_source();
        }
        Outcome::Part(self.done)
    }
}

#[cfg(test)]
#[path = "../test/transfer.rs"]
mod tests;
