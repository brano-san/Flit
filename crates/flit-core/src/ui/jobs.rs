mod summary;

use summary::FileJob;
use super::form::{Control, Form};
use super::{centered, App, Hit, Route};
use crate::archive;
use crate::fmt as format;
use crate::i18n::{P, S};
use crate::input::{Key, Mods};
use crate::limits;
use crate::location::{Location, ProviderId};
use crate::name;
use crate::open::OpenTarget;
use crate::path::FsPath;
use crate::provider::{Conflict, Failure, FileOp, OpCtl, OpId, OpProgress, PlatformErrorKind, Recover, Resolve, Stage, TabId};
use crate::git::{GitIndexLock, GitJob, GitPhase, GitProgress};
use crate::render::Rect;
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::theme::Theme;
use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

const PANEL_W: f32 = 420.0;
const PANEL_HEAD: f32 = 40.0;
const ROW_H: f32 = 76.0;
const MAX_ROWS: usize = 5;
const MENU_W: f32 = 180.0;
const MENU_ROW: f32 = 30.0;
const DIALOG_W: f32 = 480.0;
const BUTTON_W: f32 = 104.0;
const BUTTON_H: f32 = 32.0;
const POLICY_W: f32 = 200.0;
const NAME_SHARE: f32 = 0.6;
const SAMPLES: usize = 60;
const SAMPLE_EVERY: Duration = Duration::from_millis(250);
const NOTIFY_AFTER: Duration = Duration::from_secs(10);
const MAX_JOBS: usize = 100;

const G_OPS: &str = "\u{E896}";
const G_WARNING: &str = "\u{E7BA}";
const G_DONE: &str = "\u{E73E}";
const G_CLOSE: &str = "\u{E8BB}";
const G_MORE: &str = "\u{E712}";
const G_PAUSE: &str = "\u{E769}";
const G_PLAY: &str = "\u{E768}";

const REVIEW_CHOICES: [Resolve; 3] = [Resolve::Replace, Resolve::Skip, Resolve::KeepBoth];

pub(super) struct ConflictReview {
    conflicts: Vec<Conflict>,
    choices: Vec<usize>,
    visible: Vec<usize>,
}

impl ConflictReview {
    fn new(conflicts: Vec<Conflict>) -> Self {
        let choices = conflicts.iter().map(review_default).collect();
        let visible = (0..conflicts.len()).collect();
        Self { conflicts, choices, visible }
    }

    fn visible_rows(&self) -> Vec<usize> {
        let blocked: HashSet<_> = self.conflicts.iter().zip(&self.choices).filter(|(conflict, choice)| review_merge(conflict) && **choice != 0).map(|(conflict, _)| (&conflict.source, &conflict.target)).collect();
        if blocked.is_empty() {
            return (0..self.conflicts.len()).collect();
        }
        self.conflicts
            .iter()
            .enumerate()
            .filter(|(_, conflict)| {
                let mut parents = conflict.source.parent().zip(conflict.target.parent());
                while let Some((source, target)) = parents {
                    if blocked.contains(&(&source, &target)) {
                        return false;
                    }
                    parents = source.parent().zip(target.parent());
                }
                true
            })
            .map(|(row, _)| row)
            .collect()
    }

    fn controls(&self) -> impl Iterator<Item = Control> + '_ {
        self.visible.iter().map(|&row| {
            let c = &self.conflicts[row];
            let label = format!("{} · {}", name::display(c.target.file_name()), c.target.parent().unwrap_or_else(|| c.target.clone()).display());
            let actions = review_actions(c);
            let choices = actions.iter().map(|&choice| review_label(choice, review_merge(c))).chain([S::UiConflictCompare.t().to_owned()]).collect();
            Control::choice(&label, choices, self.choices[row])
        })
    }
}

const BULK_CHOICES: [&[Resolve]; 2] = [&[Resolve::Replace, Resolve::Skip, Resolve::KeepBoth, Resolve::SkipSame, Resolve::ReplaceOlder], &REVIEW_CHOICES];
const CONFLICT_ANSWERS: [S; 3] = [S::UiButtonReplace, S::UiButtonKeepBoth, S::UiButtonSkip];
const POLICY_BUTTONS: [S; 2] = [S::UiButtonSkipSame, S::UiButtonReplaceOlder];
const UNREADABLE_BUTTONS: [S; 2] = [S::UiButtonSkip, S::UiButtonCancel];
const NO_ROOM_BUTTONS: [S; 3] = [S::OpsExtraCopyAnyway, S::UiButtonRetry, S::UiButtonCancel];
const CONFIRM_BUTTONS: [S; 2] = [S::UiButtonDelete, S::UiButtonCancel];
const RESTORE_ALL_BUTTONS: [S; 2] = [S::UiButtonRestore, S::UiButtonCancel];
const RESTORE_BUTTONS: [S; 2] = [S::UiButtonRestore, S::UiButtonNotNow];
const CRASH_RESTORE_BUTTONS: [S; 3] = [S::UiButtonOpenFolder, S::UiButtonRestore, S::UiButtonNotNow];
const CRASH_BUTTONS: [S; 2] = [S::UiButtonOpenFolder, S::UiButtonNotNow];
const REPLACE_BUTTONS: [S; 2] = [S::UiButtonReplace, S::UiButtonCancel];
const FAILURE_BUTTONS: [S; 4] = [S::UiButtonRetry, S::UiButtonSkip, S::UiButtonSkipAll, S::UiButtonCancel];
const FULL_BUTTONS: [S; 2] = [S::UiButtonRetry, S::UiButtonCancel];
const UNTRASHABLE_BUTTONS: [S; 2] = [S::UiButtonDeletePermanently, S::UiButtonCancel];
const EXTENSION_BUTTONS: [S; 2] = [S::WidgetsYes, S::UiButtonNo];

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Running,
    Done,
    Failed(String),
    Cancelled,
}

struct Job {
    tab: TabId,
    id: OpId,
    kind: JobKind,
    dest: Option<Location>,
    ctl: OpCtl,
    state: JobState,
    progress: OpProgress,
    asking: bool,
    erred: bool,
    created: Instant,
    started: Option<Instant>,
    finished: Option<Instant>,
    mark: Option<(Instant, u64)>,
    speed: f64,
    samples: VecDeque<f32>,
}

enum JobKind {
    File(FileJob),
    Git { title: String, phase: Option<GitPhase>, lock: Option<GitIndexLock>, lock_error: Option<String> },
}

impl Job {
    fn can_limit_speed(&self) -> bool {
        self.can_pause() && self.ctl.copy_limit_available()
    }

    fn title(&self) -> String {
        match &self.kind {
            JobKind::File(job) => job.title(),
            JobKind::Git { title, .. } => title.clone(),
        }
    }

    fn can_pause(&self) -> bool {
        self.state == JobState::Running && matches!(self.kind, JobKind::File(_))
    }
    fn fraction(&self) -> f32 {
        let p = &self.progress;
        let f = match (self.state == JobState::Done, p.total_bytes, p.total_items) {
            (true, ..) => 1.0,
            (_, b, _) if b > 0 => p.bytes as f64 / b as f64,
            (_, _, n) if n > 0 => p.items as f64 / n as f64,
            _ => 0.0,
        };
        f.clamp(0.0, 1.0) as f32
    }

    fn by_bytes(&self) -> bool {
        self.progress.total_bytes > 0
    }

    fn sample(&mut self, now: Instant) {
        let v = if self.by_bytes() { self.progress.bytes } else { self.progress.items };
        self.started.get_or_insert(now);
        match self.mark {
            Some((t, before)) if now.duration_since(t) >= SAMPLE_EVERY => {
                self.speed = v.saturating_sub(before) as f64 / now.duration_since(t).as_secs_f64();
                self.samples.push_back(self.speed as f32);
                if self.samples.len() > SAMPLES {
                    self.samples.pop_front();
                }
                self.mark = Some((now, v));
            }
            Some(_) => {}
            None => self.mark = Some((now, v)),
        }
    }

    fn status(&self) -> String {
        match &self.state {
            JobState::Running if self.asking && self.erred => S::UiJobProblem.t().into(),
            JobState::Running if self.asking => S::UiJobConflict.t().into(),
            JobState::Running if self.ctl.is_paused() => S::UiJobPaused.t().into(),
            JobState::Running if self.progress.stage == Stage::Queued => S::UiJobQueued.t().into(),
            JobState::Running if self.progress.stage == Stage::Preparing => String::new(),
            JobState::Running => format!("{:.0}%", self.fraction() * 100.0),
            JobState::Done => S::UiJobDone.t().into(),
            JobState::Failed(_) => S::UiJobFailed.t().into(),
            JobState::Cancelled => S::UiJobCancelled.t().into(),
        }
    }

    fn detail(&self, decimal: bool) -> String {
        let p = &self.progress;
        let mut s = String::new();
        match &self.state {
            JobState::Running if self.asking => s.push_str(S::UiJobWaitingAnswer.t()),
            JobState::Running if self.ctl.is_cancelled() => s.push_str(S::UiJobCancelling.t()),
            JobState::Running if p.stage == Stage::Queued => s.push_str(S::UiJobWaitingDrive.t()),
            JobState::Running if p.stage == Stage::Preparing => s.push_str(S::UiJobPreparing.t()),
            JobState::Running if self.by_bytes() => {
                let size = |v: u64| {
                    let mut out = String::new();
                    format::size_in(&mut out, v, decimal);
                    out
                };
                crate::tr_into!(&mut s, S::UiJobBytesOf, done = size(p.bytes), total = size(p.total_bytes));
                if self.speed > 0.0 && !self.ctl.is_paused() {
                    s.push_str(" · ");
                    crate::tr_into!(&mut s, S::UiJobSpeed, size = size(self.speed as u64));
                }
                s.push_str(" · ");
                crate::trn_into!(&mut s, P::UiJobItemsOf, p.total_items, done = crate::i18n::num(p.items.min(p.total_items)));
            }
            JobState::Running => {
                if let JobKind::Git { phase: Some(phase), .. } = &self.kind {
                    return phase.label().to_owned();
                }
                crate::trn_into!(&mut s, P::UiJobItemsOf, p.total_items, done = crate::i18n::num(p.items.min(p.total_items)));
                if self.speed > 0.0 && !self.ctl.is_paused() {
                    s.push_str(" · ");
                    crate::trn_into!(&mut s, P::UiJobItemsSpeed, self.speed.round_ties_even());
                }
            }
            JobState::Done => match (self.started, self.finished) {
                (Some(a), Some(b)) => {
                    let mut secs = String::new();
                    crate::i18n::decimal(&mut secs, b.duration_since(a).as_secs_f64(), 1);
                    crate::tr_into!(&mut s, S::UiJobCompletedIn, seconds = secs);
                }
                _ => s.push_str(S::UiJobCompleted.t()),
            },
            JobState::Failed(e) => s.push_str(e),
            JobState::Cancelled if matches!(self.kind, JobKind::Git { lock: Some(_), .. }) => {
                if let JobKind::Git { lock_error: Some(error), .. } = &self.kind {
                    s.push_str(error);
                } else {
                    s.push_str(S::GitLockWarning.t());
                }
            }
            JobState::Cancelled if matches!(self.kind, JobKind::Git { .. }) => s.push_str(S::GitOpCancelled.t()),
            JobState::Cancelled => s.push_str(S::UiJobCancelledDetail.t()),
        }
        if matches!(&self.kind, JobKind::File(job) if job.empties_bin()) && self.finished.is_some() {
            s.push_str(" · ");
            crate::trn_into!(&mut s, P::DetailsCountItems, self.progress.items);
        }
        let rate = self.ctl.copy_limit();
        if rate != 0 && self.can_limit_speed() {
            s.push_str(" · ");
            crate::tr_into!(&mut s, S::UiJobCopyLimitActive, rate = crate::i18n::num(rate as u64));
        }
        s
    }
}

pub(super) enum Ask {
    Conflict { id: OpId, conflict: Conflict },
    Failure { id: OpId, failure: Failure },
    Confirm(FileOp, ProviderId),
    Untrashable(Vec<FsPath>),
    Restore { session: bool, dump: Option<FsPath> },
    ReplaceExport { path: FsPath, text: String, existing: crate::listing::Meta },
    ExtensionChange(String),
}

impl Ask {
    fn unreadable(&self) -> bool {
        matches!(self, Ask::Conflict { conflict, .. } if archive::is_unreadable(conflict) && !limits::too_large(conflict))
    }

    fn too_large(&self) -> bool {
        matches!(self, Ask::Conflict { conflict, .. } if limits::too_large(conflict))
    }

    fn name_conflict(&self) -> bool {
        matches!(self, Ask::Conflict { .. }) && !self.unreadable() && !self.too_large()
    }

    fn first_button(&self) -> usize {
        usize::from(self.name_conflict())
    }

    fn of_job(&self, job: OpId) -> bool {
        matches!(self, Ask::Conflict { id, .. } | Ask::Failure { id, .. } if *id == job)
    }
}

#[derive(Default)]
struct Rects {
    button: Rect,
    panel: Rect,
    clear: Rect,
    rows: Vec<Rect>,
    menu: Vec<Rect>,
    dialog: Rect,
    buttons: Vec<Rect>,
    check: Rect,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Outcome {
    None,
    Done,
    Failed,
}

#[derive(Default)]
pub(super) struct Jobs {
    list: Vec<Job>,
    pub open: bool,
    menu: Option<usize>,
    cursor: Option<OpId>,
    first: usize,
    unseen_failure: bool,
    r: Rects,
    opened: Option<Instant>,
    notice: Option<(OpId, String, Instant)>,
    pending_hints: VecDeque<(OpId, Instant)>,
}

impl Jobs {
    pub fn opened(&mut self, now: Instant) -> Option<Instant> {
        match self.open {
            true => Some(*self.opened.get_or_insert(now)),
            false => self.opened.take().and(None),
        }
    }

    pub fn running(&self) -> bool {
        self.list.iter().any(|j| j.state == JobState::Running)
    }

    pub fn outcome(&self) -> Outcome {
        match self.list.iter().filter(|j| j.finished.is_some()).max_by_key(|j| j.finished).map(|j| &j.state) {
            Some(JobState::Failed(_)) => Outcome::Failed,
            Some(JobState::Done) => Outcome::Done,
            _ => Outcome::None,
        }
    }

    fn visible(&self) -> std::ops::Range<usize> {
        self.first..self.list.len().min(self.first + MAX_ROWS)
    }

    fn at(&self, row: usize) -> Option<&Job> {
        self.index(row).map(|i| &self.list[i])
    }

    fn cursor_row(&self) -> Option<usize> {
        let at = self.cursor.and_then(|id| self.list.iter().rposition(|j| j.id == id)).or_else(|| self.list.len().checked_sub(1))?;
        Some(self.list.len() - 1 - at)
    }

    fn index(&self, row: usize) -> Option<usize> {
        self.list.len().checked_sub(row.checked_add(1)?)
    }

    fn menu_keys(&self, row: usize) -> smallvec::SmallVec<[S; 4]> {
        let mut items = smallvec::SmallVec::new();
        let Some(j) = self.at(row) else { return items };
        if j.dest.is_some() {
            items.push(S::UiJobOpenDestination);
        }
        if j.can_pause() {
            items.push(if j.ctl.is_paused() { S::UiJobResume } else { S::UiJobPause });
        }
        if matches!(j.kind, JobKind::Git { lock: Some(_), .. }) {
            items.push(S::GitLockRemove);
        }
        items.push(if j.state == JobState::Running { S::UiButtonCancel } else { S::UiJobRemove });
        if j.can_limit_speed() {
            items.push(S::UiJobCopyLimit);
        }
        items
    }

    fn progress(&self) -> Option<f32> {
        let running = self.list.iter().filter(|j| j.state == JobState::Running);
        let (sum, count) = running.fold((0.0, 0usize), |(sum, count), j| (sum + j.fraction(), count + 1));
        (count > 0).then_some(sum / count as f32)
    }

    pub(super) fn set_bin_total(&mut self, id: OpId, items: usize) {
        if let Some(job) = self.list.iter_mut().find(|job| job.id == id) {
            job.progress.items = items as u64;
        }
    }

    fn cancel_rect(row: Rect, s: impl Fn(f32) -> f32) -> Rect {
        Rect::new(row.right() - s(64.0), row.y + s(6.0), s(28.0), s(24.0))
    }

    fn pause_rect(row: Rect, s: impl Fn(f32) -> f32) -> Rect {
        Rect::new(row.right() - s(94.0), row.y + s(6.0), s(28.0), s(24.0))
    }

    fn more_rect(row: Rect, s: impl Fn(f32) -> f32) -> Rect {
        Rect::new(row.right() - s(34.0), row.y + s(6.0), s(28.0), s(24.0))
    }
}

fn restore_buttons(session: bool, dump: bool) -> &'static [S] {
    match (session, dump) {
        (true, true) => &CRASH_RESTORE_BUTTONS,
        (false, true) => &CRASH_BUTTONS,
        _ => &RESTORE_BUTTONS,
    }
}

fn quoted(p: &FsPath) -> String {
    crate::tr!(S::UiQuoted, name = crate::redact::passwords(&name::display(p.file_name())))
}

fn confirm_text(op: &FileOp, name: &mut dyn FnMut(&FsPath) -> String) -> (&'static str, String) {
    let mut names = |v: Vec<&FsPath>| match v.as_slice() {
        [one] => crate::tr!(S::UiConfirmDeleteOne, name = name(one)),
        many => crate::trn!(P::UiConfirmDeleteMany, many.len()),
    };
    match op {
        FileOp::Trash(items) if items.len() == 1 => (S::UiConfirmTrash.t(), crate::tr!(S::UiConfirmTrashOne, name = name(&items[0]))),
        FileOp::Trash(items) => (S::UiConfirmTrash.t(), crate::trn!(P::UiConfirmTrashMany, items.len())),
        FileOp::Delete(items) => (S::UiConfirmDelete.t(), names(items.iter().collect())),
        FileOp::Purge(pairs) => (S::UiConfirmDelete.t(), names(pairs.iter().map(|(_, original)| original).collect())),
        FileOp::Restore(pairs) if pairs.len() == 1 => (S::UiConfirmRestore.t(), crate::tr!(S::UiConfirmRestoreOne, name = name(&pairs[0].1))),
        FileOp::Restore(pairs) => (S::UiConfirmRestore.t(), crate::trn!(P::UiConfirmRestoreMany, pairs.len())),
        _ => (S::UiConfirmEmpty.t(), S::UiConfirmEmptyText.t().into()),
    }
}

fn meta_line(label: S, m: &crate::listing::Meta, offset: i32, style: &format::Style) -> String {
    let mut what = String::new();
    if m.attrs & crate::listing::attr::DIR != 0 {
        what.push_str(S::UiConflictFolder.t());
    } else {
        format::size_in(&mut what, m.size, style.decimal);
    }
    if m.modified > 0 {
        let mut date = String::new();
        format::datetime_in(&mut date, m.modified, offset, style);
        crate::tr!(S::UiConflictMetaModified, label = label.t(), what = what, date = date)
    } else {
        crate::tr!(S::UiConflictMeta, label = label.t(), what = what)
    }
}

fn fit_middle<B: TextBackend>(g: &mut Gfx<B>, text: String, font: FontStyle, width: f32) -> String {
    if g.measure(&text, font) <= width {
        return text;
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |keep: usize| {
        let tail = keep / 2;
        chars[..keep - tail].iter().chain(['\u{2026}'].iter()).chain(&chars[chars.len() - tail..]).collect::<String>()
    };
    let (mut fits, mut over) = (0, chars.len());
    while over - fits > 1 {
        let keep = (fits + over) / 2;
        if g.measure(&cut(keep), font) <= width {
            fits = keep;
        } else {
            over = keep;
        }
    }
    cut(fits)
}

fn two_rows<'a, B: TextBackend>(g: &mut Gfx<B>, text: &'a str, font: FontStyle, width: f32) -> Vec<&'a str> {
    let rows = super::settings_page::wrap(g, text, font, width);
    match rows.get(1) {
        Some(second) => vec![rows[0], &text[second.as_ptr() as usize - text.as_ptr() as usize..]],
        None => rows,
    }
}

fn can_delete_instead(ask: &Ask) -> bool {
    matches!(ask, Ask::Confirm(FileOp::Trash(_), _))
}

fn check_label(ask: &Ask) -> Option<S> {
    match ask {
        Ask::Conflict { .. } if ask.too_large() => None,
        Ask::Conflict { .. } if ask.unreadable() => Some(S::UiConflictSkipAll),
        Ask::Conflict { .. } => Some(S::UiConflictApplyAll),
        _ => can_delete_instead(ask).then_some(S::UiConfirmDeleteInstead),
    }
}

impl App {
    pub(super) fn track_job(&mut self, tab: TabId, id: OpId, provider: &ProviderId, op: &FileOp, ctl: &OpCtl) {
        if let Some((summary, dest)) = FileJob::describe(provider, op) {
            self.track_job_kind(tab, id, JobKind::File(summary), dest, ctl);
        }
    }

    pub(super) fn track_git_job(&mut self, tab: TabId, job: &GitJob, dir: &FsPath, title: String) {
        self.track_job_kind(tab, job.id, JobKind::Git { title, phase: None, lock: None, lock_error: None }, Some(Location::from_local(dir.clone())), &job.ctl);
    }

    fn track_job_kind(&mut self, tab: TabId, id: OpId, kind: JobKind, dest: Option<Location>, ctl: &OpCtl) {
        let created = Instant::now();
        let started = matches!(kind, JobKind::Git { .. }).then_some(created);
        let job = Job { tab, id, kind, dest, ctl: ctl.clone(), state: JobState::Running, progress: OpProgress::default(), asking: false, erred: false, created, started, finished: None, mark: None, speed: 0.0, samples: VecDeque::new() };
        if let Some(k) = self.ops.jobs.list.iter().position(|j| j.state != JobState::Running).filter(|_| self.ops.jobs.list.len() >= MAX_JOBS) {
            self.ops.jobs.list.remove(k);
        }
        if !self.ops.jobs.open && matches!(job.kind, JobKind::File(_)) {
            let at = created + Duration::from_millis(450);
            self.ops.jobs.pending_hints.push_back((id, at));
            self.arm_timer(created, at);
        }
        self.invalidate_job_rows();
        self.ops.jobs.list.push(job);
        self.layout();
        self.dirty = true;
    }

    pub(super) fn git_job_progress(&mut self, id: OpId, progress: GitProgress) {
        if let Some(j) = self.job_mut(id).filter(|j| j.state == JobState::Running) {
            if let JobKind::Git { phase, .. } = &mut j.kind {
                *phase = Some(progress.phase);
                j.progress = OpProgress { stage: Stage::Running, items: progress.percent.into(), total_items: 100, ..Default::default() };
                self.dirty = true;
            }
        }
    }

    pub(super) fn git_job_lock(&mut self, id: OpId, index_lock: GitIndexLock) {
        if let Some(j) = self.job_mut(id) {
            if let JobKind::Git { lock, .. } = &mut j.kind {
                *lock = Some(index_lock);
                self.dirty = true;
            }
        }
    }

    pub(super) fn git_index_lock_removed(&mut self, id: OpId, error: Option<&str>) {
        if let Some(j) = self.job_mut(id) {
            if let JobKind::Git { lock, lock_error, .. } = &mut j.kind {
                if let Some(error) = error {
                    *lock_error = Some(crate::tr!(S::GitLockRemoveFailed, error = error));
                } else {
                    *lock = None;
                    *lock_error = None;
                }
                self.dirty = true;
            }
        }
    }

    pub(super) fn cancel_git_jobs(&self) {
        for j in self.ops.jobs.list.iter().filter(|j| j.state == JobState::Running && matches!(j.kind, JobKind::Git { .. })) {
            j.ctl.cancel();
        }
    }

    fn job_mut(&mut self, id: OpId) -> Option<&mut Job> {
        self.ops.jobs.list.iter_mut().find(|j| j.id == id)
    }

    pub(super) fn job_progress(&mut self, id: OpId, progress: OpProgress, now: Instant) {
        match self.job_mut(id) {
            Some(j) => {
                j.progress = progress;
                j.sample(now);
            }
            None => {
                self.op_waits(id, progress.stage == Stage::Queued);
                self.form_progress(id, &progress);
            }
        }
        self.dirty = true;
    }

    pub(super) fn job_conflict(&mut self, id: OpId, conflict: Conflict) {
        if let Some(j) = self.job_mut(id) {
            (j.asking, j.erred) = (true, false);
        }
        self.push_ask(Ask::Conflict { id, conflict });
    }

    pub(super) fn job_conflicts(&mut self, id: OpId, conflicts: Vec<Conflict>) {
        let Some(job) = self.job_mut(id) else {
            if let Some(ctl) = self.op_ctl(id) {
                ctl.cancel();
            }
            return;
        };
        if job.state != JobState::Running {
            job.ctl.cancel();
            return;
        }
        if job.ctl.is_cancelled() {
            return;
        }
        if conflicts.is_empty() {
            job.ctl.answer_conflicts(Vec::new());
            return;
        }
        job.asking = true;
        self.dialogs.conflict_batches.push_back((id, conflicts));
        if !self.active {
            self.effects.push(super::Effect::Window(super::WindowCmd::Attention));
        }
        self.show_conflict_table();
        self.layout();
        self.dirty = true;
    }

    pub(super) fn show_conflict_table(&mut self) {
        if self.dialogs.form.is_some() || !self.dialogs.asks.is_empty() {
            return;
        }
        if let Some(form) = self.dialogs.suspended_conflicts.take() {
            self.dialogs.form = Some(form);
            return;
        }
        let Some((id, conflicts)) = self.dialogs.conflict_batches.pop_front() else { return };
        let bulk = |control: usize| std::iter::once(S::UiConflictPerItem.t().to_owned()).chain(BULK_CHOICES[control].iter().map(|&choice| review_label(choice, control == 1))).collect();
        let review = ConflictReview::new(conflicts);
        let mut controls = vec![Control::choice(S::UiConflictAllFiles.t(), bulk(0), 0), Control::choice(S::UiConflictAllFolders.t(), bulk(1), 0)];
        controls.extend(review.controls());
        self.dialogs.form = Some(Form::new(super::archive::Kind::ConflictTable { id, review }, S::UiConflictReviewTitle.t(), controls, vec![S::ArchiveOk.t(), S::UiButtonCancel.t()]));
    }

    pub(super) fn conflict_table_changed(&mut self, index: usize) {
        let Some(form) = self.dialogs.form.as_mut() else { return };
        let selected = form.choice(index);
        let super::archive::Kind::ConflictTable { review, .. } = &mut form.kind else { return };
        let row = index.checked_sub(2).and_then(|at| review.visible.get(at).copied());
        if let Some(row) = row.filter(|&row| selected == review_actions(&review.conflicts[row]).len()) {
            let c = &review.conflicts[row];
            let incoming = meta_line(S::UiConflictNew, &c.from, self.utc_offset_min, &self.style);
            let current = meta_line(S::UiConflictExisting, &c.to, self.utc_offset_min, &self.style);
            if let Some(Control::Choice { sel, .. }) = form.controls.get_mut(index) {
                *sel = review.choices[row];
            }
            form.say(format!("{incoming} · {current}"), false);
            return self.layout_form();
        }
        let mut folder_change = index == 1;
        if index < 2 && selected > 0 {
            let choice = BULK_CHOICES[index][selected - 1];
            for (c, selection) in review.conflicts.iter().zip(&mut review.choices) {
                if usize::from(review_folder(c)) == index && (index == 0 || choice != Resolve::Replace || review_merge(c)) {
                    let Some(action) = choice.decide(c) else { continue };
                    let actions = review_actions(c);
                    *selection = actions.iter().position(|&a| a == action).unwrap_or(actions.len() - 1);
                }
            }
        } else if let Some(row) = row {
            review.choices[row] = selected;
            folder_change = review_merge(&review.conflicts[row]);
        }
        if folder_change {
            let visible = review.visible_rows();
            if visible != review.visible {
                review.visible = visible;
                form.controls.truncate(2);
                form.controls.extend(review.controls());
            }
        }
        if index < 2 && selected > 0 {
            for (&row, control) in review.visible.iter().zip(form.controls.iter_mut().skip(2)) {
                if let Control::Choice { sel, .. } = control {
                    *sel = review.choices[row];
                }
            }
        }
        form.say("", false);
        self.layout_form();
    }

    pub(super) fn submit_conflict_table(&mut self, form: Form, id: OpId) -> Option<Form> {
        let super::archive::Kind::ConflictTable { review, .. } = &form.kind else { return None };
        let answers = review.conflicts.iter().zip(&review.choices).map(|(c, &choice)| review_actions(c)[choice]).collect();
        if let Some(job) = self.job_mut(id) {
            job.asking = false;
            job.ctl.answer_conflicts(answers);
        }
        None
    }

    pub(super) fn job_failure(&mut self, id: OpId, failure: Failure) {
        if let Some(j) = self.job_mut(id) {
            (j.asking, j.erred) = (true, true);
        }
        self.push_ask(Ask::Failure { id, failure });
    }

    fn push_ask(&mut self, ask: Ask) {
        if self.dialogs.asks.is_empty() {
            self.dialogs.all = false;
            self.dialogs.sel = ask.first_button();
            if !self.active {
                self.effects.push(super::Effect::Window(super::WindowCmd::Attention));
            }
        }
        self.dialogs.asks.push_back(ask);
        self.layout();
        self.dirty = true;
    }

    pub(super) fn job_done(&mut self, tab: TabId, id: OpId, error: Option<&str>, cancelled: bool, now: Instant) {
        if !self.pending_op(tab, id) && !self.ops.jobs.list.iter().any(|j| j.id == id && j.tab == tab) {
            return;
        }
        let asked = |a: &Ask| a.of_job(id);
        if self.dialogs.asks.front().is_some_and(asked) {
            self.dialogs.all = false;
            self.dialogs.sel = self.dialogs.asks.iter().find(|a| !asked(a)).map_or(0, Ask::first_button);
        }
        self.dialogs.asks.retain(|a| !asked(a));
        self.dialogs.conflict_batches.retain(|(job, _)| *job != id);
        let matches_job = |f: &Form| matches!(f.kind, super::archive::Kind::ConflictTable { id: job, .. } if job == id);
        if self.dialogs.form.as_ref().is_some_and(matches_job) {
            self.dialogs.form = None;
        }
        if self.dialogs.suspended_conflicts.as_ref().is_some_and(matches_job) {
            self.dialogs.suspended_conflicts = None;
        }
        let Some(j) = self.job_mut(id) else { return };
        j.state = match error {
            _ if cancelled || (matches!(j.kind, JobKind::File(_)) && j.ctl.is_cancelled()) => JobState::Cancelled,
            Some(e) => JobState::Failed(e.to_owned()),
            None => JobState::Done,
        };
        j.started.get_or_insert(j.created);
        j.finished = Some(now);
        j.asking = false;
        let took = now.saturating_duration_since(j.created);
        let failed = matches!(j.state, JobState::Failed(_));
        let announced = !matches!(j.state, JobState::Cancelled);
        let (items, title) = (j.progress.items, j.title());
        let git = matches!(j.kind, JobKind::Git { .. });
        if self.ops.jobs.notice.as_ref().is_some_and(|n| n.0 == id) {
            self.ops.jobs.notice = None;
        }
        self.ops.jobs.pending_hints.retain(|hint| hint.0 != id);
        if announced && took >= NOTIFY_AFTER {
            let text = if failed {
                crate::tr!(S::UiJobNotifyFailed, title = title)
            } else if git || items == 0 {
                crate::tr!(S::GitDoneNotify, title = title)
            } else {
                crate::trn!(P::UiJobNotifyDone, items, title = title)
            };
            if self.active {
                self.show_job_notice(id, text, now, 6);
            } else {
                self.effects.push(super::Effect::Notify(text));
            }
        }
        if took.as_millis() > super::bottom::ELAPSED_MIN_MS {
            self.tab_mut().stats.op = Some(took);
        }
        self.ops.jobs.unseen_failure |= failed && !self.ops.jobs.open;
        self.show_conflict_table();
        self.layout();
        self.dirty = true;
    }

    pub(super) fn ask_confirm(&mut self, op: FileOp) {
        self.ask_confirm_on(ProviderId::Local, op);
    }

    pub(super) fn ask_confirm_on(&mut self, provider: ProviderId, op: FileOp) {
        self.push_ask(Ask::Confirm(op, provider));
    }

    pub(super) fn offer_delete(&mut self, tab: TabId, id: OpId, items: Vec<FsPath>) {
        if items.is_empty() || self.job_mut(id).is_none_or(|j| j.tab != tab || j.state != JobState::Running || j.ctl.is_cancelled()) {
            return;
        }
        self.push_ask(Ask::Untrashable(items));
    }

    pub(super) fn ask_extension_change(&mut self, name: String) {
        self.push_ask(Ask::ExtensionChange(name));
    }

    pub fn ask_replace_export(&mut self, path: FsPath, text: String, size: u64, modified: i64) {
        self.push_ask(Ask::ReplaceExport { path, text, existing: crate::listing::Meta { size, modified, ..Default::default() } });
    }

    pub fn offer_restore(&mut self) {
        self.push_ask(Ask::Restore { session: true, dump: None });
    }

    pub fn offers_restore(&self) -> bool {
        self.dialogs.asks.iter().any(|ask| matches!(ask, Ask::Restore { session: true, .. }))
    }

    pub fn offer_crash_report(&mut self, session: bool, dump: FsPath) {
        self.push_ask(Ask::Restore { session, dump: Some(dump) });
    }

    fn offer_crash_folder(&mut self, dump: &FsPath) {
        let Some(folder) = dump.parent() else { return };
        let select = Some(dump.file_name().to_vec());
        self.dispatch(vec![Route { folder: Location::from_local(folder), select }], OpenTarget::NewTab, Instant::now());
    }

    pub fn jobs_open(&self) -> bool {
        self.ops.jobs.open
    }

    pub fn running_jobs(&self) -> usize {
        self.ops.jobs.list.iter().filter(|j| j.state == JobState::Running).count()
    }

    pub fn keeps_awake(&self) -> bool {
        self.ops.jobs.list.iter().any(|j| j.state == JobState::Running && !j.ctl.is_paused()) || self.hashing()
    }

    pub fn overall_progress(&self) -> Option<(f32, bool)> {
        let progress = self.ops.jobs.progress()?;
        let held = !self.dialogs.asks.is_empty() || self.ops.jobs.list.iter().any(|j| j.state == JobState::Running && j.ctl.is_paused());
        Some((progress, held))
    }

    pub fn close_window(&mut self, now: Instant) {
        self.leave(super::WindowCmd::Close, super::confirm::Confirmed::Close, now)
    }

    pub fn quit_app(&mut self, now: Instant) {
        self.leave(super::WindowCmd::Quit, super::confirm::Confirmed::Quit, now)
    }

    fn leave(&mut self, cmd: super::WindowCmd, then: super::confirm::Confirmed, now: Instant) {
        let running = self.running_jobs();
        if running == 0 {
            return self.effects.push(super::Effect::Window(cmd));
        }
        let s = |v: f32| (v * self.scale).round();
        let anchor = self.tabs.panels.caption.get(2).copied().filter(|r| r.w > 0.0).unwrap_or_else(|| Rect::new(self.size.0 - s(46.0), 0.0, s(46.0), s(32.0)));
        let question = crate::trn!(P::UiCloseRunning, running);
        self.ask(anchor, (&question, S::UiCloseCancel.t()), true, then, now);
    }

    pub fn job_states(&self) -> Vec<(String, JobState, OpProgress)> {
        self.ops.jobs.list.iter().map(|j| (j.title(), j.state.clone(), j.progress)).collect()
    }

    pub fn asking(&self) -> Option<&str> {
        match self.dialogs.asks.front() {
            Some(a) if a.unreadable() => Some("unreadable"),
            Some(a) if a.too_large() => Some("too_large"),
            Some(Ask::Conflict { .. }) => Some("conflict"),
            Some(Ask::Failure { failure, .. }) if failure.fatal => Some("full"),
            Some(Ask::Failure { .. }) => Some("failure"),
            Some(Ask::Confirm(..)) => Some("confirm"),
            Some(Ask::Untrashable(_)) => Some("untrashable"),
            Some(Ask::Restore { .. }) => Some("restore"),
            Some(Ask::ReplaceExport { .. }) => Some("replace"),
            Some(Ask::ExtensionChange(_)) => Some("extension"),
            None => self.dialogs.form.as_ref().map(|f| f.kind.name()),
        }
    }

    fn show_job_notice(&mut self, id: OpId, text: String, now: Instant, seconds: u64) {
        let until = now + Duration::from_secs(seconds);
        self.ops.jobs.notice = Some((id, text, until));
        self.arm_timer(now, until);
        self.dirty = true;
    }

    pub(super) fn job_notice_timer(&mut self, now: Instant) {
        while let Some(&(id, at)) = self.ops.jobs.pending_hints.front() {
            if now < at {
                self.arm_timer(now, at);
                break;
            }
            self.ops.jobs.pending_hints.pop_front();
            if self.active && !self.jobs_open() && self.ops.jobs.notice.is_none() {
                if let Some(job) = self.ops.jobs.list.iter().find(|j| j.id == id && j.state == JobState::Running && !j.asking && !j.ctl.is_cancelled()) {
                    self.show_job_notice(id, crate::tr!(S::UiJobViewProgress, title = job.title()), now, 4);
                }
            }
        }
        if let Some((_, _, until)) = self.ops.jobs.notice {
            if now < until {
                self.arm_timer(now, until);
            } else {
                self.ops.jobs.notice = None;
                self.layout();
                self.dirty = true;
            }
        }
    }

    pub(super) fn job_notice(&self) -> Option<(Rect, &str)> {
        let (_, text, _) = self.ops.jobs.notice.as_ref()?;
        if self.dialogs.modal() || self.jobs_open() || self.search.active || self.nav.palette.is_some() {
            return None;
        }
        let pad = self.s(8.0);
        let w = self.s(PANEL_W).min((self.size.0 - 2.0 * pad).max(0.0));
        let x = (self.layout.ops_button.right() - w).max(pad);
        Some((Rect::new(x, self.layout.toolbar.bottom() + self.s(2.0), w, self.s(40.0)), text))
    }

    pub fn toggle_jobs(&mut self) {
        self.ops.jobs.notice = None;
        self.ops.jobs.pending_hints.clear();
        self.ops.jobs.open = !self.ops.jobs.open;
        self.ops.jobs.menu = None;
        if self.ops.jobs.open {
            self.ops.jobs.unseen_failure = false;
            self.ops.jobs.first = 0;
            self.ops.jobs.cursor = None;
        }
        self.layout();
        self.dirty = true;
    }

    fn panel_has_keys(&self) -> bool {
        self.ops.jobs.open && self.focus == super::Focus::List && !self.search.active && !self.settings_open() && !self.is_renaming() && self.nav.palette.is_none() && self.text_field_hit().is_none()
    }

    fn panel_key(&mut self, key: Key, m: Mods) -> bool {
        let Some(row) = self.ops.jobs.cursor_row() else { return key == Key::Delete || (key == Key::Enter && m == Mods::default()) };
        match key {
            Key::Up | Key::Down if m == Mods::default() => self.point_job(if key == Key::Up { row.saturating_sub(1) } else { row + 1 }),
            Key::Space if m == Mods::default() => self.pause_job(row),
            Key::Delete if m == Mods::default() => self.cancel_job(row),
            Key::Enter if m == Mods::default() => {}
            Key::Delete => {}
            _ => return false,
        }
        true
    }

    pub(super) fn point_job(&mut self, row: usize) {
        let jobs = &mut self.ops.jobs;
        let row = row.min(jobs.list.len().saturating_sub(1));
        jobs.cursor = jobs.at(row).map(|j| j.id);
        jobs.first = jobs.first.clamp((row + 1).saturating_sub(MAX_ROWS), row);
        jobs.menu = None;
        self.layout();
        self.dirty = true;
    }

    pub(super) fn job_a11y_id(&self, h: Hit) -> Option<u64> {
        let (part, row) = match h {
            Hit::OpsRow(row) => (0, row),
            Hit::OpsPause(row) => (1, row),
            Hit::OpsCancel(row) => (2, row),
            _ => return None,
        };
        let job = self.ops.jobs.at(row).filter(|_| self.ops.jobs.open)?;
        Some(crate::hash::hash(&("job", self.tab().id, job.id, part)) | super::a11y::LEAF)
    }

    pub(super) fn jobs_accessibility(&self, tree: &mut crate::a11y::Tree, targets: &mut Vec<(u64, Hit)>) -> Option<usize> {
        use crate::a11y::Role;
        const PANEL: u64 = 26;
        let r = &self.ops.jobs.r;
        if !self.ops.jobs.open || self.search.active || r.panel.w <= 0.0 {
            return None;
        }
        let s = |v: f32| (v * self.scale).round();
        let list = tree.add(0, PANEL, Role::List, S::UiJobOperations.t(), r.panel);
        let mut focus = list;
        if self.ops.jobs.list.is_empty() {
            tree.nodes[list].value = S::UiJobNone.t().into();
        }
        for (k, &rect) in r.rows.iter().enumerate() {
            let row = self.ops.jobs.first + k;
            let Some(job) = self.ops.jobs.at(row) else { continue };
            let running = job.state == JobState::Running;
            let pause = if job.ctl.is_paused() { S::UiJobResume } else { S::UiJobPause };
            let mut parent = list;
            for (hit, role, name, bounds, shown) in [
                (Hit::OpsRow(row), Role::ListItem, job.title(), rect, true),
                (Hit::OpsPause(row), Role::Button, pause.t().into(), Jobs::pause_rect(rect, s), job.can_pause()),
                (Hit::OpsCancel(row), Role::Button, S::UiButtonCancel.t().into(), Jobs::cancel_rect(rect, s), running),
            ] {
                let Some(id) = self.job_a11y_id(hit).filter(|_| shown) else { continue };
                let node = tree.add(parent, id, role, name, bounds);
                targets.push((id, hit));
                if role == Role::ListItem {
                    parent = node;
                    let (status, detail) = (job.status(), job.detail(self.style.decimal));
                    (tree.nodes[node].value, tree.nodes[node].help) = if status.is_empty() { (detail, String::new()) } else { (status, detail) };
                    if self.ops.jobs.cursor_row() == Some(row) {
                        tree.nodes[node].selected = true;
                        focus = node;
                    }
                }
            }
        }
        if self.ops.jobs.list.iter().any(|j| j.state != JobState::Running) {
            super::a11y::put(tree, targets, list, Hit::OpsClear, Role::Button, S::UiJobClearCompleted.t(), r.clear);
        }
        self.panel_has_keys().then_some(focus)
    }

    fn invalidate_job_rows(&mut self) {
        self.ops.jobs.menu = None;
        if matches!(self.pressed, Hit::OpsMenu(_) | Hit::OpsMore(_) | Hit::OpsPause(_) | Hit::OpsCancel(_) | Hit::OpsRow(_)) {
            self.pressed = Hit::None;
        }
    }

    pub fn clear_completed(&mut self) {
        self.ops.jobs.list.retain(|j| j.state == JobState::Running);
        self.invalidate_job_rows();
        self.ops.jobs.first = 0;
        self.layout();
        self.dirty = true;
    }

    pub fn cancel_job(&mut self, row: usize) {
        if let Some(j) = self.ops.jobs.at(row).filter(|j| j.state == JobState::Running) {
            j.ctl.cancel();
            self.dirty = true;
        }
    }

    pub fn pause_job(&mut self, row: usize) {
        let Some(i) = self.ops.jobs.index(row) else { return };
        let j = &mut self.ops.jobs.list[i];
        if j.can_pause() {
            j.ctl.pause(!j.ctl.is_paused());
            (j.mark, j.speed) = (None, 0.0);
            self.dirty = true;
        }
    }

    fn run_job_menu(&mut self, item: S, now: Instant) {
        let Some(row) = self.ops.jobs.menu.take() else { return };
        let Some(i) = self.ops.jobs.index(row) else { return };
        let job = &self.ops.jobs.list[i];
        match item {
            _ if !self.ops.jobs.menu_keys(row).contains(&item) => {}
            S::UiJobOpenDestination => {
                if let Some(folder) = job.dest.clone() {
                    self.ops.jobs.open = false;
                    self.dispatch(vec![Route { folder, select: None }], OpenTarget::NewTab, now);
                }
            }
            S::UiButtonCancel => self.cancel_job(row),
            S::UiJobPause | S::UiJobResume => self.pause_job(row),
            S::GitLockRemove => {
                if let JobKind::Git { lock: Some(lock), .. } = &job.kind {
                    let controls = vec![Control::paragraph(crate::tr!(S::GitLockConfirm, path = lock.path.display()))];
                    let kind = super::archive::Kind::GitRemoveIndexLock { id: job.id, lock: lock.clone() };
                    self.open_form(Form::new(kind, S::GitLockTitle.t(), controls, vec![S::UiButtonDelete.t(), S::UiButtonCancel.t()]));
                }
            }
            S::UiJobCopyLimit => {
                let value = job.ctl.copy_limit().to_string();
                let controls = vec![Control::text(S::UiJobCopyLimitUnit.t(), &value, "")];
                self.open_form(Form::new(super::archive::Kind::CopyLimit(job.id), S::UiJobCopyLimitTitle.t(), controls, vec![S::ArchiveOk.t(), S::UiButtonCancel.t()]));
            }
            S::UiJobRemove => {
                self.ops.jobs.list.remove(i);
                self.invalidate_job_rows();
                self.ops.jobs.first = self.ops.jobs.first.min(self.ops.jobs.list.len().saturating_sub(MAX_ROWS));
            }
            _ => {}
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn submit_copy_limit(&mut self, mut form: Form, id: OpId) -> Option<Form> {
        let job = self.job_mut(id).filter(|j| j.can_limit_speed())?;
        let Ok(rate) = form.text(0).trim().parse::<u32>() else {
            form.say(S::UiJobCopyLimitInvalid.t(), true);
            return Some(form);
        };
        job.ctl.set_copy_limit(rate);
        self.dirty = true;
        None
    }

    fn answer(&mut self, button: usize) {
        let key = self.dialog_keys().get(button).copied();
        let Some(ask) = self.dialogs.asks.pop_front() else { return };
        let (two, too_large) = (!ask.name_conflict(), ask.too_large());
        match ask {
            Ask::Conflict { id, .. } => {
                let choice = match key {
                    Some(S::OpsExtraCopyAnyway) => Some((limits::ROOM_ANYWAY, false)),
                    Some(S::UiButtonRetry) => Some((limits::ROOM_RETRY, false)),
                    _ if two => [Some((Resolve::Skip, self.dialogs.all)), None][button.min(1)],
                    Some(S::UiButtonReplace) => Some((Resolve::Replace, self.dialogs.all)),
                    Some(S::UiButtonKeepBoth) => Some((Resolve::KeepBoth, self.dialogs.all)),
                    Some(S::UiButtonSkip) => Some((Resolve::Skip, self.dialogs.all)),
                    Some(S::UiButtonSkipSame) => Some((Resolve::SkipSame, true)),
                    Some(S::UiButtonReplaceOlder) => Some((Resolve::ReplaceOlder, true)),
                    _ => None,
                };
                if let Some(ctl) = self.op_ctl(id) {
                    match choice {
                        Some((c, all)) => ctl.answer(c, all && !too_large),
                        None => ctl.cancel(),
                    }
                }
                if let Some(j) = self.job_mut(id) {
                    j.asking = false;
                }
            }
            Ask::Failure { id, failure } => {
                let choice = if failure.fatal { [Some((Recover::Retry, false)), None][button.min(1)] } else { [Some((Recover::Retry, false)), Some((Recover::Skip, false)), Some((Recover::Skip, true)), None][button.min(3)] };
                if let Some(ctl) = self.op_ctl(id) {
                    match choice {
                        Some((c, all)) => ctl.answer_failure(c, all),
                        None => ctl.cancel(),
                    }
                }
                if let Some(j) = self.job_mut(id) {
                    j.asking = false;
                }
            }
            Ask::Confirm(FileOp::Trash(items), provider) if button == 0 && self.dialogs.all => self.start_confirmed(provider, FileOp::Delete(items)),
            Ask::Confirm(op, provider) if button == 0 => self.start_confirmed(provider, op),
            Ask::Untrashable(items) if button == 0 => self.start_confirmed(ProviderId::Local, FileOp::Delete(items)),
            Ask::Restore { session, dump } => match restore_buttons(session, dump.is_some()).get(button) {
                Some(S::UiButtonRestore) => self.effects.push(super::Effect::RestoreSession),
                Some(S::UiButtonOpenFolder) => {
                    if let Some(dump) = dump {
                        self.offer_crash_folder(&dump);
                    }
                    if session {
                        self.push_ask(Ask::Restore { session, dump: None });
                    }
                }
                _ if session => self.effects.push(super::Effect::DeclineSession),
                _ => {}
            },
            Ask::ReplaceExport { path, text, .. } if button == 0 => {
                self.effects.push(super::Effect::Settings(super::SettingsCmd::Export { path, text, replace: true }));
            }
            Ask::ExtensionChange(_) => self.extension_change_answered(button == 0),
            Ask::Confirm(..) | Ask::Untrashable(_) | Ask::ReplaceExport { .. } => {}
        }
        self.dialogs.all = false;
        self.dialogs.sel = self.dialogs.asks.front().map_or(0, Ask::first_button);
        self.show_conflict_table();
        self.layout();
        self.dirty = true;
    }

    fn conflict_keys(&self, id: OpId) -> Vec<S> {
        let skipping_same = self.op_ctl(id).is_some_and(|c| c.policy() == Some(Resolve::SkipSame));
        let policies = POLICY_BUTTONS.into_iter().filter(|&k| !(skipping_same && k == S::UiButtonSkipSame));
        CONFLICT_ANSWERS.into_iter().chain(policies).chain([S::UiButtonCancel]).collect()
    }

    fn dialog_keys(&self) -> Vec<S> {
        let keys: &[S] = match self.dialogs.asks.front() {
            Some(Ask::Conflict { conflict, .. }) if limits::is_short_of_space(conflict) => &NO_ROOM_BUTTONS,
            Some(a) if a.unreadable() || a.too_large() => &UNREADABLE_BUTTONS,
            Some(Ask::Conflict { id, .. }) => return self.conflict_keys(*id),
            Some(Ask::Failure { failure, .. }) if failure.fatal => &FULL_BUTTONS,
            Some(Ask::Failure { .. }) => &FAILURE_BUTTONS,
            Some(Ask::Confirm(FileOp::Restore(_), _)) => &RESTORE_ALL_BUTTONS,
            Some(Ask::Confirm(..)) => &CONFIRM_BUTTONS,
            Some(Ask::Untrashable(_)) => &UNTRASHABLE_BUTTONS,
            Some(Ask::Restore { session, dump }) => restore_buttons(*session, dump.is_some()),
            Some(Ask::ReplaceExport { .. }) => &REPLACE_BUTTONS,
            Some(Ask::ExtensionChange(_)) => &EXTENSION_BUTTONS,
            None => &[],
        };
        let mut keys = keys.to_vec();
        if matches!(self.dialogs.asks.front(), Some(Ask::Failure { failure, .. }) if failure.error.kind == PlatformErrorKind::SymlinkPrivilege) {
            if let Some(first) = keys.first_mut() {
                *first = S::MenuLinksRetryAdmin;
            }
        }
        keys
    }

    pub(super) fn dialog_check(&self) -> Option<(&'static str, Rect)> {
        self.dialogs.asks.front().and_then(check_label).map(|label| (label.t(), self.ops.jobs.r.check))
    }

    pub(super) fn dialog_check_focused(&self) -> bool {
        self.dialog_check().is_some() && self.dialogs.sel == self.dialog_keys().len()
    }

    pub(super) fn focus_dialog_check(&mut self) {
        self.dialogs.sel = self.dialog_keys().len();
    }

    fn dialog_default(&self) -> usize {
        if self.dialog_check_focused() {
            self.dialogs.asks.front().map_or(0, Ask::first_button)
        } else {
            self.dialogs.sel
        }
    }

    pub(super) fn dialog_buttons(&self) -> Vec<&'static str> {
        self.dialog_keys().into_iter().map(S::t).collect()
    }

    pub(super) fn jobs_char(&mut self, c: char) -> bool {
        if !self.dialogs.modal() {
            return false;
        }
        let conflict = self.dialogs.asks.front().is_some_and(Ask::name_conflict);
        if !conflict || self.mods.ctrl || self.mods.alt {
            return true;
        }
        let typed = upper(c);
        if self.mods.shift {
            if typed.is_some() && typed == first_letter(S::UiConflictApplyAll.t()) {
                self.dialogs.all = !self.dialogs.all;
            }
        } else {
            let letters: Vec<Option<char>> = self.dialog_keys().iter().map(|k| CONFLICT_ANSWERS.contains(k).then(|| first_letter(k.t())).flatten()).collect();
            if let Some(k) = letters.iter().rposition(|l| l.is_some() && *l == typed) {
                self.answer(k);
            }
        }
        self.dirty = true;
        true
    }

    pub(super) fn jobs_key(&mut self, key: Key, m: Mods) -> bool {
        if !self.dialogs.asks.is_empty() {
            let buttons = self.dialog_buttons().len();
            let n = buttons + usize::from(self.dialog_check().is_some());
            match key {
                Key::Escape => self.answer(buttons - 1),
                Key::Space if self.dialog_check_focused() => self.dialogs.all = !self.dialogs.all,
                Key::Enter | Key::Space => self.answer(self.dialog_default()),
                Key::Left => self.dialogs.sel = (self.dialogs.sel + n - 1) % n,
                Key::Right | Key::Tab if !m.shift => self.dialogs.sel = (self.dialogs.sel + 1) % n,
                Key::Tab => self.dialogs.sel = (self.dialogs.sel + n - 1) % n,
                _ => {}
            }
            self.dirty = true;
            return true;
        }
        if self.form_key(key, m) {
            return true;
        }
        if self.ops.jobs.open && key == Key::Escape {
            self.ops.jobs.open = false;
            self.ops.jobs.menu = None;
            self.dirty = true;
            return true;
        }
        self.panel_has_keys() && self.panel_key(key, m)
    }

    pub(super) fn jobs_wheel(&mut self, dy: f32, now: Instant) -> bool {
        if !self.ops.jobs.open || !matches!(self.hover, Hit::OpsPanel | Hit::OpsRow(_) | Hit::OpsCancel(_) | Hit::OpsPause(_) | Hit::OpsMore(_)) {
            return false;
        }
        let rows = self.wheel_steps.add(super::pointer::Steps::Jobs, dy, now);
        if rows == 0 {
            return true;
        }
        let max = self.ops.jobs.list.len().saturating_sub(MAX_ROWS) as isize;
        self.ops.jobs.first = (self.ops.jobs.first as isize - rows as isize).clamp(0, max) as usize;
        self.ops.jobs.menu = None;
        self.layout();
        self.dirty = true;
        true
    }

    pub(super) fn ops_button_visible(&self) -> bool {
        self.ops_button_always || self.ops.jobs.notice.is_some() || self.ops.jobs.running() || self.ops.jobs.open || self.ops.jobs.unseen_failure
    }

    pub(super) fn layout_jobs(&mut self) {
        self.layout_form();
        let policy: Vec<bool> = self.dialog_keys().iter().map(|k| POLICY_BUTTONS.contains(k)).collect();
        let (w, h, sc) = (self.size.0, self.size.1, self.scale);
        let s = |v: f32| (v * sc).round();
        let button = self.layout.ops_button;
        let j = &mut self.ops.jobs;
        j.r = Rects { button, ..Default::default() };
        if j.open && button.w > 0.0 {
            let pw = s(PANEL_W).min(w - s(16.0));
            let x = (button.right() - pw).max(s(8.0));
            let y = self.layout.toolbar.bottom() + s(2.0);
            let rows = j.visible().len().max(1);
            j.r.panel = Rect::new(x, y, pw, s(PANEL_HEAD) + rows as f32 * s(ROW_H) + s(6.0));
            j.r.clear = Rect::new(j.r.panel.right() - s(140.0), y + s(6.0), s(130.0), s(28.0));
            j.r.rows = j.visible().map(|k| Rect::new(x + s(6.0), y + s(PANEL_HEAD) + (k - j.first) as f32 * s(ROW_H), pw - s(12.0), s(ROW_H))).collect();
            if let Some(row) = j.menu.filter(|r| j.visible().contains(r)) {
                let more = Jobs::more_rect(j.r.rows[row - j.first], s);
                let n = j.menu_keys(row).len();
                let row_height = s(MENU_ROW);
                let mut top = more.bottom() + s(2.0);
                if top + n as f32 * row_height > h {
                    top = (more.y - s(2.0) - n as f32 * row_height).max(s(4.0));
                }
                j.r.menu = (0..n).map(|k| Rect::new(more.right() - s(MENU_W), top + k as f32 * row_height, s(MENU_W), row_height)).collect();
            }
        }
        if let Some(ask) = self.dialogs.asks.front() {
            let elevating = matches!(ask, Ask::Failure { failure, .. } if failure.error.kind == PlatformErrorKind::SymlinkPrivilege);
            let checked = check_label(ask).is_some();
            let policies = policy.iter().filter(|&&p| p).count();
            let buttons = policy.len() - policies - usize::from(elevating);
            let row_h = if elevating {
                s(58.0)
            } else if policies > 0 {
                s(BUTTON_H) + s(10.0)
            } else {
                0.0
            };
            let dh = row_h
                + match ask {
                    Ask::Conflict { .. } if ask.too_large() => s(168.0),
                    Ask::Conflict { .. } => s(254.0),
                    Ask::Failure { .. } => s(190.0),
                    _ if checked => s(208.0),
                    Ask::Confirm(..) | Ask::Untrashable(_) | Ask::Restore { .. } | Ask::ReplaceExport { .. } | Ask::ExtensionChange(_) => s(168.0),
                };
            let dw = s(DIALOG_W).min(w - s(32.0));
            let d = Rect::new(((w - dw) / 2.0).round(), ((h - dh) / 2.0).round().max(s(40.0)), dw, dh);
            let gap = s(8.0);
            let bw = s(BUTTON_W).min((dw - s(40.0) - gap * (buttons as f32 - 1.0)) / buttons as f32);
            let pw = s(POLICY_W).min((dw - s(40.0) - gap * (policies as f32 - 1.0)) / policies.max(1) as f32);
            let (right, row_y) = (d.right() - s(20.0), d.bottom() - s(20.0) - s(BUTTON_H));
            let (mut main, mut extra) = (0, 0);
            j.r.buttons = policy
                .iter()
                .enumerate()
                .map(|(index, &p)| {
                    if elevating && index == 0 {
                        Rect::new(d.x + s(20.0), row_y - row_h, dw - s(40.0), s(48.0))
                    } else if p {
                        extra += 1;
                        Rect::new(d.x + s(20.0) + (extra - 1) as f32 * (pw + gap), row_y - row_h, pw, s(BUTTON_H))
                    } else {
                        main += 1;
                        Rect::new(right - (buttons + 1 - main) as f32 * bw - (buttons - main) as f32 * gap, row_y, bw, s(BUTTON_H))
                    }
                })
                .collect();
            j.r.check = if checked { Rect::new(d.x + s(20.0), row_y - row_h - s(40.0), dw - s(40.0), s(28.0)) } else { Rect::default() };
            j.r.dialog = d;
        }
    }

    pub(super) fn jobs_hit(&self, x: f32, y: f32) -> Option<Hit> {
        let r = &self.ops.jobs.r;
        if self.dialogs.asks.is_empty() && self.dialogs.form.is_some() {
            return self.form_hit(x, y);
        }
        if self.dialogs.modal() {
            if let Some(k) = r.buttons.iter().position(|b| b.contains(x, y)) {
                return Some(Hit::DialogButton(k));
            }
            if r.check.contains(x, y) {
                return Some(Hit::DialogCheck);
            }
            if self.in_title(y) {
                return Some(self.caption_hit(x, y));
            }
            return Some(if r.dialog.contains(x, y) { Hit::Dialog } else { Hit::Modal });
        }
        if self.job_notice().is_some_and(|(r, _)| r.contains(x, y)) || self.nav.palette.is_none() && r.button.contains(x, y) {
            return Some(Hit::OpsButton);
        }
        if !self.ops.jobs.open {
            return None;
        }
        if let Some(k) = r.menu.iter().position(|m| m.contains(x, y)) {
            let item = self.ops.jobs.menu.and_then(|row| self.ops.jobs.menu_keys(row).get(k).copied());
            return Some(item.map_or(Hit::OpsPanel, Hit::OpsMenu));
        }
        if !r.panel.contains(x, y) {
            return None;
        }
        if r.clear.contains(x, y) {
            return Some(Hit::OpsClear);
        }
        let s = |v: f32| (v * self.scale).round();
        for (k, &row) in r.rows.iter().enumerate() {
            let i = self.ops.jobs.first + k;
            if Jobs::more_rect(row, s).contains(x, y) {
                return Some(Hit::OpsMore(i));
            }
            let job = self.ops.jobs.at(i);
            let running = job.is_some_and(|j| j.state == JobState::Running);
            if running && Jobs::cancel_rect(row, s).contains(x, y) {
                return Some(Hit::OpsCancel(i));
            }
            if job.is_some_and(Job::can_pause) && Jobs::pause_rect(row, s).contains(x, y) {
                return Some(Hit::OpsPause(i));
            }
            if row.contains(x, y) {
                return Some(Hit::OpsRow(i));
            }
        }
        Some(Hit::OpsPanel)
    }

    pub(super) fn jobs_mouse_down(&mut self, h: Hit) -> bool {
        let ours = matches!(h, Hit::Modal | Hit::Dialog | Hit::DialogButton(_) | Hit::DialogCheck | Hit::Form(_) | Hit::OpsButton | Hit::OpsPanel | Hit::OpsRow(_) | Hit::OpsClear | Hit::OpsCancel(_) | Hit::OpsPause(_) | Hit::OpsMore(_) | Hit::OpsMenu(_));
        if !ours {
            if self.ops.jobs.open {
                self.ops.jobs.open = false;
                self.ops.jobs.menu = None;
                self.layout();
            }
            return false;
        }
        if !matches!(h, Hit::OpsMore(_) | Hit::OpsMenu(_)) {
            self.ops.jobs.menu = None;
        }
        self.pressed = h;
        self.dirty = true;
        true
    }

    pub(super) fn jobs_click(&mut self, h: Hit, now: Instant) -> bool {
        match h {
            Hit::OpsButton => self.toggle_jobs(),
            Hit::OpsClear => self.clear_completed(),
            Hit::OpsCancel(row) => self.cancel_job(row),
            Hit::OpsPause(row) => self.pause_job(row),
            Hit::OpsMore(row) => {
                self.ops.jobs.menu = if self.ops.jobs.menu == Some(row) { None } else { Some(row) };
                self.layout();
            }
            Hit::OpsMenu(item) => self.run_job_menu(item, now),
            Hit::DialogButton(k) => self.answer(k),
            Hit::DialogCheck => self.dialogs.all = !self.dialogs.all,
            Hit::Form(_) => return self.form_up(h),
            _ => return false,
        }
        self.dirty = true;
        true
    }

    pub(super) fn draw_ops_button<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let r = self.layout.ops_button;
        if r.w <= 0.0 {
            return;
        }
        let (s2, s4) = (self.s(2.0), self.s(4.0));
        let lit = if self.ops.jobs.open { 1.0 } else { self.lit(Hit::OpsButton) };
        if lit > 0.0 {
            let c = if self.pressed == Hit::OpsButton || self.ops.jobs.open { t.button_pressed } else { super::widgets::faded(t.button_hover, lit) };
            g.dl.round_rect(r.inset(s2, 0.0), c, s4);
        }
        let progress = self.ops.jobs.progress();
        let (glyph, color) = match (progress.is_none(), self.ops.jobs.outcome()) {
            (false, _) => (G_OPS, t.accent),
            (true, Outcome::Failed) => (G_WARNING, t.error),
            (true, Outcome::Done) => (G_DONE, t.text),
            (true, Outcome::None) => (G_OPS, t.text),
        };
        centered(g, r, glyph, self.icon_font(12.0), color);
        if let Some(f) = progress {
            let bar = Rect::new(r.x + self.s(8.0), r.bottom() - self.s(5.0), r.w - self.s(16.0), s2.max(2.0));
            g.dl.round_rect(bar, t.separator, s2);
            g.dl.round_rect(Rect::new(bar.x, bar.y, (bar.w * f).max(s2), bar.h), t.accent, s2);
        }
        if self.ops.jobs.unseen_failure {
            let d = self.s(6.0);
            g.dl.round_rect(Rect::new(r.right() - self.s(9.0), r.y + self.s(4.0), d, d), t.error, d / 2.0);
        }
    }

    pub(super) fn draw_jobs<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let now = self.last_frame.unwrap_or_else(Instant::now);
        if let Some((r, text)) = self.job_notice() {
            super::widgets::Paint::new(g, t, self.scale).frame(r);
            let font = self.ui_font(13.0);
            let m = g.metrics(font);
            g.dl.rect(Rect::new(r.x, r.y + self.s(6.0), self.s(3.0), r.h - self.s(12.0)), t.accent);
            let x = r.x + self.s(12.0);
            let y = (r.y + (r.h + m.ascent - m.descent) / 2.0).round();
            let width = (r.w - self.s(24.0)).max(0.0);
            let finished = self.ops.jobs.notice.as_ref().and_then(|n| self.ops.jobs.list.iter().find(|j| j.id == n.0 && j.finished.is_some()));
            if let Some(job) = finished.filter(|_| g.measure(text, font) > width) {
                let (state, color) = if matches!(job.state, JobState::Failed(_)) { (S::UiJobFailed.t(), t.error) } else { (S::UiJobDone.t(), t.text) };
                let w = g.text(x, y, state, font, color, width) + self.s(12.0);
                g.text(x + w, y, &job.title(), font, t.text_dim, (width - w).max(0.0));
            } else {
                g.text(x, y, text, font, t.text, width);
            }
        }
        if let Some(since) = self.ops.jobs.opened(now).filter(|_| !self.search.active) {
            let from = g.dl.instances.len();
            self.draw_panel(g, t);
            let p = self.ops.jobs.r.panel;
            self.keep_ghost(g, super::widgets::Ghost::Jobs, from, (p.right(), p.y));
            self.pop(g, from, since, (p.right(), p.y));
        }
        if self.dialogs.form.is_some() {
            self.draw_form(g, t);
        }
        if !self.dialogs.asks.is_empty() {
            self.draw_dialog(g, t);
        }
    }

    fn draw_panel<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let (font, small, bold) = (self.ui_font(13.0), self.ui_font(12.0), FontStyle::new(FontFamily::Ui, 14.0 * self.scale, true));
        let icons = self.icon_font(10.0);
        let (s4, s6, s12) = (self.s(4.0), self.s(6.0), self.s(12.0));
        let s = |v: f32| (v * self.scale).round();
        let p = self.ops.jobs.r.panel;
        super::widgets::Paint::new(g, t, self.scale).frame(p);
        let m = g.metrics(bold);
        let head = (p.y + (s(PANEL_HEAD) + m.ascent - m.descent) / 2.0).round();
        g.text(p.x + s12 + s6, head, S::UiJobOperations.t(), bold, t.text, p.w / 2.0);
        let clear = self.ops.jobs.r.clear;
        let done = self.ops.jobs.list.iter().any(|j| j.state != JobState::Running);
        let lit = self.lit(Hit::OpsClear);
        if lit > 0.0 && done {
            g.dl.round_rect(clear, super::widgets::faded(t.button_hover, lit), s4);
        }
        let label = S::UiJobClearCompleted.t();
        let lw = g.measure(label, small);
        g.text(clear.right() - lw - s(8.0), head, label, small, if done { t.accent } else { t.text_dim.alpha(0x70) }, f32::INFINITY);
        g.dl.set_clip(Some(p));
        if self.ops.jobs.list.is_empty() {
            let baseline = (p.y + s(PANEL_HEAD) + s(ROW_H) / 2.0).round();
            g.text(p.x + s12 + s6, baseline, S::UiJobNone.t(), font, t.text_dim, p.w - 2.0 * s12);
        }
        let rows = self.ops.jobs.r.rows.clone();
        for (k, &row) in rows.iter().enumerate() {
            let i = self.ops.jobs.first + k;
            let Some(j) = self.ops.jobs.at(i) else { continue };
            let failed = matches!(j.state, JobState::Failed(_));
            if failed {
                g.dl.round_rect(row, t.error.alpha(0x1C), s4);
                g.dl.round_rect(Rect::new(row.x + s(2.0), row.y + s(6.0), s(3.0), row.h - s(12.0)), t.error, s(1.5));
            }
            let lit = if self.ops.jobs.menu == Some(i) { 1.0 } else { self.lit(Hit::OpsRow(i)).max(self.lit(Hit::OpsCancel(i))).max(self.lit(Hit::OpsPause(i))).max(self.lit(Hit::OpsMore(i))) };
            if lit > 0.0 {
                g.dl.round_rect(row, super::widgets::faded(t.hover, lit), s4);
            }
            if k > 0 {
                g.dl.rect(Rect::new(row.x + s12, row.y, row.w - 2.0 * s12, 1.0), t.separator);
            }
            if self.ops.jobs.cursor_row() == Some(i) && self.active && self.panel_has_keys() {
                g.dl.outline(row.inset(s(1.0), s(1.0)), t.focus_ring, s4, s(1.0).max(1.0));
            }
            let running = j.state == JobState::Running;
            let (more, cancel, pause) = (Jobs::more_rect(row, s), Jobs::cancel_rect(row, s), Jobs::pause_rect(row, s));
            let status = j.status();
            let sw = g.measure(&status, small);
            let title_end = if j.can_pause() {
                pause.x
            } else if running {
                cancel.x
            } else {
                more.x
            } - s(8.0)
                - sw;
            let pause_glyph = if j.ctl.is_paused() { G_PLAY } else { G_PAUSE };
            let mt = g.metrics(font);
            let title_y = (row.y + s(6.0) + (s(24.0) + mt.ascent - mt.descent) / 2.0).round();
            let title_x = if failed {
                centered(g, Rect::new(row.x + s12, row.y + s(6.0), s(16.0), s(24.0)), G_WARNING, icons, t.error);
                row.x + s12 + s(20.0)
            } else {
                row.x + s12
            };
            g.text(title_x, title_y, &j.title(), font, t.text, title_end - title_x - s(8.0));
            let status_color = match j.state {
                JobState::Failed(_) => t.error,
                JobState::Done => t.text_dim,
                _ => t.accent,
            };
            g.text(title_end, title_y, &status, small, status_color, f32::INFINITY);
            for (b, glyph, show, hit) in [(pause, pause_glyph, j.can_pause(), Hit::OpsPause(i)), (cancel, G_CLOSE, running, Hit::OpsCancel(i)), (more, G_MORE, true, Hit::OpsMore(i))] {
                if !show {
                    continue;
                }
                let lit = if hit == Hit::OpsMore(i) && self.ops.jobs.menu == Some(i) { 1.0 } else { self.lit(hit) };
                if lit > 0.0 {
                    g.dl.round_rect(b, super::widgets::faded(t.button_hover, lit), s4);
                }
                centered(g, b, glyph, icons, t.text_dim);
            }
            let graph = Rect::new(row.x + s12, row.y + s(30.0), row.w - 2.0 * s12, s(14.0));
            let peak = j.samples.iter().copied().fold(0.0f32, f32::max);
            if peak > 0.0 {
                let bw = graph.w / SAMPLES as f32;
                let x0 = graph.right() - j.samples.len() as f32 * bw;
                for (n, &v) in j.samples.iter().enumerate() {
                    let bh = (graph.h * v / peak).max(1.0);
                    g.dl.rect(Rect::new(x0 + n as f32 * bw, graph.bottom() - bh, bw.max(1.0), bh), t.accent.alpha(0x50));
                }
            }
            let bar = Rect::new(graph.x, graph.bottom() + s(2.0), graph.w, s(4.0));
            g.dl.round_rect(bar, t.separator, s(2.0));
            let fill = match j.state {
                JobState::Failed(_) => t.error,
                JobState::Cancelled => t.text_dim,
                _ => t.accent,
            };
            g.dl.round_rect(Rect::new(bar.x, bar.y, (bar.w * j.fraction()).max(if j.fraction() > 0.0 { s(4.0) } else { 0.0 }), bar.h), fill, s(2.0));
            let detail = j.detail(self.style.decimal);
            let ms = g.metrics(small);
            let dy = (bar.bottom() + s(4.0) + (s(18.0) + ms.ascent - ms.descent) / 2.0).round();
            let dcolor = if matches!(j.state, JobState::Failed(_)) { t.error } else { t.text_dim };
            g.text(row.x + s12, dy, &detail, small, dcolor, row.w - 2.0 * s12);
        }
        g.dl.set_clip(None);
        if let Some(row) = self.ops.jobs.menu {
            let items = self.ops.jobs.menu_keys(row);
            let menu = &self.ops.jobs.r.menu;
            if let (Some(first), Some(last)) = (menu.first(), menu.last()) {
                let bg = Rect::new(first.x, first.y, first.w, last.bottom() - first.y);
                super::widgets::Paint::new(g, t, self.scale).frame(bg);
                for (r, item) in menu.iter().zip(items) {
                    let lit = self.lit(Hit::OpsMenu(item));
                    if lit > 0.0 {
                        g.dl.round_rect(r.inset(s(3.0), s(2.0)), super::widgets::faded(t.hover, lit), s4);
                    }
                    let baseline = (r.y + (r.h + g.metrics(font).ascent - g.metrics(font).descent) / 2.0).round();
                    g.text(r.x + s12, baseline, item.t(), font, t.text, r.w - 2.0 * s12);
                }
            }
        }
    }

    pub(super) fn dialog_text(&self) -> Option<(String, Vec<String>)> {
        self.dialog_text_with(&mut quoted)
    }

    fn dialog_text_with(&self, name: &mut dyn FnMut(&FsPath) -> String) -> Option<(String, Vec<String>)> {
        let offset = self.utc_offset_min;
        Some(match self.dialogs.asks.front() {
            Some(Ask::Conflict { conflict: c, .. }) if limits::too_large(c) => {
                let size = |b: u64| {
                    let mut out = String::new();
                    format::size_in(&mut out, b, self.style.decimal);
                    out
                };
                let lines = if limits::is_short_of_space(c) {
                    vec![crate::tr!(S::OpsExtraNoRoom, need = size(c.from.size), folder = name(&c.target), free = size(c.to.size)), S::OpsExtraNoRoomHint.t().into()]
                } else {
                    vec![crate::tr!(S::OpsExtraOverLimit, name = name(&c.source), size = size(c.from.size), limit = size(c.to.size)), S::OpsExtraOverLimitHint.t().into()]
                };
                (S::OpsExtraTooLargeTitle.t().into(), lines)
            }
            Some(Ask::Conflict { conflict: c, .. }) if archive::is_unreadable(c) => {
                let lines = vec![crate::tr!(S::UiConflictUnreadable, name = name(&c.source)), S::UiConflictUnreadableHint.t().into()];
                (S::UiConflictUnreadableTitle.t().into(), lines)
            }
            Some(Ask::Conflict { conflict: c, .. }) => {
                let folder = c.target.parent().map(|p| name(&p)).unwrap_or_default();
                let both_dirs = c.from.attrs & c.to.attrs & crate::listing::attr::DIR != 0;
                let mut lines = vec![crate::tr!(S::UiConflictExists, name = name(&c.target), folder = folder), meta_line(S::UiConflictNew, &c.from, offset, &self.style), meta_line(S::UiConflictExisting, &c.to, offset, &self.style)];
                if both_dirs {
                    lines.push(S::UiConflictMerge.t().into());
                } else if c.identical() {
                    lines.push(S::UiConflictIdentical.t().into());
                }
                (S::UiConflictTitle.t().into(), lines)
            }
            Some(Ask::Failure { id, failure: f }) => {
                let key = self.ops.jobs.list.iter().find(|j| j.id == *id).map_or(S::UiFailureOther, |j| match &j.kind {
                    JobKind::File(job) => job.failure,
                    JobKind::Git { .. } => S::UiFailureOther,
                });
                let folder = f.path.parent().map(|p| p.display().into_owned()).unwrap_or_default();
                let hint = if f.fatal { S::UiFailureFullHint.t().to_owned() } else { crate::tr!(S::UiFailureWhere, folder = folder) };
                let title = if f.fatal { S::UiFailureFullTitle.t().to_owned() } else { crate::tr!(key, name = name(&f.path)) };
                (title, vec![crate::redact::passwords(&crate::i18n::localize(&f.error.message)).into_owned(), hint])
            }
            Some(Ask::Confirm(op, provider)) => {
                let (title, text) = confirm_text(op, name);
                let note = match op {
                    FileOp::Trash(_) if *provider != ProviderId::Local => S::UiConfirmNoteLinuxTrash,
                    FileOp::Trash(_) => S::UiConfirmNoteBin,
                    FileOp::Restore(_) => S::UiConfirmNoteRestore,
                    _ => S::UiConfirmNoteUndo,
                }
                .t();
                (title.into(), vec![text, note.into()])
            }
            Some(Ask::Untrashable(items)) => {
                let text = match items.as_slice() {
                    [one] => crate::tr!(S::UiConfirmUntrashableOne, name = name(one)),
                    many => crate::trn!(P::UiConfirmUntrashableMany, many.len()),
                };
                (S::UiConfirmDelete.t().into(), vec![text, S::UiConfirmNoteUndo.t().into()])
            }
            Some(Ask::ReplaceExport { path, existing, .. }) => {
                (crate::tr!(S::UiExportReplaceTitle, name = name(path)), vec![crate::tr!(S::UiExportReplace, folder = path.parent().map(|p| name(&p)).unwrap_or_default()), meta_line(S::UiConflictExisting, existing, offset, &self.style)])
            }
            Some(Ask::ExtensionChange(name)) => (S::UiOpsExtensionTitle.t().into(), vec![crate::tr!(S::UiOpsExtensionWarning, name = name)]),
            Some(Ask::Restore { session, dump }) => {
                let title = if *session { S::UiSessionRestoreTitle } else { S::UiSessionCrashTitle };
                let first = dump.as_ref().map_or_else(|| S::UiSessionCrashed.t().into(), |d| crate::tr!(S::UiSessionCrashReport, name = name(d)));
                (title.t().into(), std::iter::once(first).chain(session.then(|| S::UiSessionRestore.t().into())).collect())
            }
            None => return None,
        })
    }

    pub(super) fn dialog_rects(&self) -> (Rect, &[Rect]) {
        (self.ops.jobs.r.dialog, &self.ops.jobs.r.buttons)
    }

    fn draw_dialog<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let (font, small, bold) = (self.ui_font(13.0), self.ui_font(12.0), FontStyle::new(FontFamily::Ui, 16.0 * self.scale, true));
        let s = |v: f32| (v * self.scale).round();
        let (s4, s8, s20) = (s(4.0), s(8.0), s(20.0));
        let d = self.ops.jobs.r.dialog;
        g.dl.round_rect(d, t.bg, s8);
        g.dl.outline(d, t.popup_border, s8, 1.0);
        let room = d.w - 2.0 * s20;
        let Some((title, lines)) = self.dialog_text_with(&mut |p| fit_middle(g, quoted(p), font, room * NAME_SHARE)) else { return };
        let mb = g.metrics(bold);
        let mut y = d.y + s20 + mb.ascent;
        g.text(d.x + s20, y.round(), &title, bold, t.text, d.w - 2.0 * s20);
        y += s(12.0);
        let mf = g.metrics(font);
        let tall = matches!(self.dialogs.asks.front(), Some(Ask::Failure { .. } | Ask::ExtensionChange(_)));
        for (k, line) in lines.iter().enumerate() {
            y += s(22.0);
            let (style, color) = if k == 0 { (font, t.text) } else { (small, t.text_dim) };
            let rows = if k == 0 { two_rows(g, line, font, room) } else { vec![line.as_str()] };
            for (r, row) in rows.iter().enumerate() {
                g.text(d.x + s20, (y + r as f32 * s(18.0)).round() - mf.descent, row, style, color, room);
            }
            if k == 0 && (tall || rows.len() > 1) {
                y += s(18.0);
            }
        }
        let check = self.ops.jobs.r.check;
        if check.w > 0.0 {
            let bx = Rect::new(check.x, check.y + (check.h - s(18.0)) / 2.0, s(18.0), s(18.0));
            if self.dialogs.all {
                g.dl.round_rect(bx, t.accent, s4);
                g.dl.check(bx, crate::theme::ink_on(t.accent));
            } else {
                g.dl.outline(bx, if self.hover == Hit::DialogCheck { t.accent } else { t.text_dim }, s4, s(1.0).max(1.0));
            }
            let baseline = (check.y + (check.h + mf.ascent - mf.descent) / 2.0).round();
            let label = self.dialogs.asks.front().and_then(check_label).map_or("", S::t);
            let w = g.text(bx.right() + s8, baseline, label, font, t.text, check.w - bx.w - s8);
            if self.dialog_check_focused() {
                let ring = Rect::new(bx.x - s4, check.y, bx.w + s8 + w + 2.0 * s4, check.h);
                g.dl.outline(ring, t.focus_ring, s4, s(2.0).max(2.0));
            }
        }
        let labels = self.dialog_buttons();
        let buttons = self.ops.jobs.r.buttons.clone();
        let default = self.dialog_default();
        for (k, (b, label)) in buttons.iter().zip(labels).enumerate() {
            let primary = k == default;
            let hot = self.hover == Hit::DialogButton(k);
            if primary {
                g.dl.round_rect(*b, if hot { t.accent.alpha(0xD0) } else { t.accent }, s4);
            } else {
                g.dl.round_rect(*b, if hot { t.button_pressed } else { t.button_hover }, s4);
                g.dl.outline(*b, t.input_border, s4, 1.0);
            }
            if k == 0 && label == S::MenuLinksRetryAdmin.t() {
                let rows = super::settings_page::wrap(g, label, font, (b.w - s(16.0)).max(1.0));
                let height = mf.ascent + mf.descent;
                let top = b.y + (b.h - height * rows.len() as f32) / 2.0;
                for (line, text) in rows.into_iter().enumerate() {
                    let width = g.measure(text, font);
                    g.text((b.x + (b.w - width) / 2.0).round(), (top + mf.ascent + line as f32 * height).round(), text, font, if primary { t.bg } else { t.text }, b.w - s(16.0));
                }
            } else {
                let lw = g.measure(label, font);
                let baseline = (b.y + (b.h + mf.ascent - mf.descent) / 2.0).round();
                g.text((b.x + (b.w - lw) / 2.0).round(), baseline, label, font, if primary { t.bg } else { t.text }, b.w);
            }
        }
    }
}

fn review_actions(conflict: &Conflict) -> &'static [Resolve] {
    if (conflict.from.attrs ^ conflict.to.attrs) & crate::listing::attr::DIR == 0 {
        &REVIEW_CHOICES
    } else {
        &REVIEW_CHOICES[1..]
    }
}

fn review_label(choice: Resolve, merge: bool) -> String {
    match choice {
        Resolve::Replace if merge => S::UiConflictMergeFolders,
        Resolve::Replace => S::UiButtonReplace,
        Resolve::Skip => S::UiButtonSkip,
        Resolve::KeepBoth => S::UiConflictRenameIncoming,
        Resolve::SkipSame => S::UiButtonSkipSame,
        Resolve::ReplaceOlder => S::UiButtonReplaceOlder,
    }
    .t()
    .to_owned()
}

fn review_default(conflict: &Conflict) -> usize {
    if review_merge(conflict) {
        0
    } else {
        review_actions(conflict).len() - 1
    }
}

fn review_merge(conflict: &Conflict) -> bool {
    use crate::listing::attr::{DIR, LINK};
    conflict.from.attrs & (DIR | LINK) == DIR && conflict.to.attrs & (DIR | LINK) == DIR
}

fn review_folder(conflict: &Conflict) -> bool {
    conflict.from.attrs & crate::listing::attr::DIR != 0
}

#[cfg(test)]
#[path = "../../test/ui/jobs.rs"]
mod tests;

fn first_letter(label: &str) -> Option<char> {
    label.chars().find(|c| c.is_alphabetic()).and_then(upper)
}

fn upper(c: char) -> Option<char> {
    c.to_uppercase().next()
}
