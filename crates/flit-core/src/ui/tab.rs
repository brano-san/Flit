use super::columns::Pane;
use super::tree::{Awaited, TreeState};
use crate::hash::FxHashSet;
use super::field::Field;
use super::details::Columns;
use super::layouts::{LayoutMode, Sizes};
use super::{Effect, LoadStats};
use crate::input::Mods;
use crate::library;
use crate::listing::{attr, ChangeKind, DirChange, DirSnapshot, EntryKey, FsError, FsErrorKind, Listing, NOT_RESPONDING_CODE, NO_NETWORK_BROWSER_CODE};
use crate::location::{Location, ProviderId};
use crate::name;
use crate::nav::History;
use crate::provider::{GenToken, ProviderRequest, SnapshotSlot, TabId};
use crate::sort::{CaseMode, GroupField, GroupSpec, SortField, SortKeys, SortSpec, ViewSpec};
use crate::view::DirView;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

const TYPE_AHEAD_RESET: Duration = Duration::from_millis(1000);
const LIST_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(250), Duration::from_millis(750)];
pub(super) const SUBFOLDERS_MARK: &str = " [...]";

pub(super) struct Loading {
    pub gen: u64,
    pub since: Instant,
    pub select: Option<EntryKey>,
    pub restore: Option<crate::nav::Restore>,
    scanned: u32,
    pub note: Option<String>,
    pub properties: bool,
    retries: usize,
    pub retry_at: Option<Instant>,
    intent: u64,
    scroll: f32,
}

pub(super) struct Kept {
    pub select: Option<EntryKey>,
    pub restore: Option<crate::nav::Restore>,
    pub properties: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct UndoBar {
    pub count: usize,
    pub since: Instant,
    pub entry: u64,
}

#[derive(Default)]
pub(super) struct Recount {
    pub started: Option<Instant>,
    pub took: Duration,
    pub due: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveOff {
    Limit,
    Failed,
}

pub(super) struct Status {
    pub text: String,
    pub error: bool,
    pub issued: Instant,
    pub waiting: bool,
}

pub struct Tab {
    pub id: TabId,
    pub(super) history: History,
    pub(super) gen: u64,
    pub(super) cancel: GenToken,
    pub(super) sizes_cancel: GenToken,
    pub(super) slot: Arc<SnapshotSlot>,
    pub(super) watching: Option<ProviderId>,
    pub(super) view_spec: ViewSpec,
    pub(super) suspended_tag_sort: bool,
    pub(super) suspended_tag_group: bool,
    pub(super) columns: Columns,
    pub(super) props: super::shell_props::ShellProps,
    pub(super) mode: LayoutMode,
    pub(super) look: LayoutMode,
    pub(super) sizes: Sizes,
    pub(super) fit_pending: bool,
    pub(super) fit_keeps_name: bool,
    pub(super) fit_column: Option<super::Column>,
    pub(super) loading: Option<Loading>,
    pub(super) view: Option<DirView>,
    pub(super) picture_scan: Option<super::view_rules::PictureScan>,
    pub(super) view_loc: Location,
    network_listing: bool,
    network_cache: VecDeque<Arc<DirSnapshot>>,
    pub(super) discovered_servers: Option<Arc<DirSnapshot>>,
    pub(super) status: Option<Status>,
    pub(super) live_off: Option<LiveOff>,
    pub(super) discovery: super::network::DiscoveryCheck,
    pub(super) undo: Option<UndoBar>,
    pub(super) pending_diffs: VecDeque<DirChange>,
    pub(super) crumbs: Vec<(String, Location)>,
    pub(super) trail: Location,
    pub(super) ghosts: Vec<(String, Location)>,
    pub stats: LoadStats,
    pub(super) scroll: f32,
    pub(super) scroll_target: f32,
    pub(super) scroll_x: f32,
    pub(super) panes_back: f32,
    pub(super) reveal_pending: bool,
    pub(super) properties_due: bool,
    pub(super) motion: TabMotion,
    type_ahead: String,
    type_ahead_at: Option<Instant>,
    pub(super) filter: Option<Field>,
    pub(super) panes: Vec<Pane>,
    pub(super) git: Option<std::sync::Arc<crate::git::GitInfo>>,
    pub(super) git_stale: bool,
    pub(super) zoom: u8,
    pub(super) subfolders: bool,
    pub(super) deep_search: Option<Location>,
    pub(super) deep_gen: u64,
    pub(super) tree: TreeState,
    pub(super) hidden_types: FxHashSet<u64>,
    pub(super) retain_filter: bool,
    pub(super) sizing: (u64, FxHashSet<u32>),
    pub(super) recount: Recount,
    pub(super) last_used: u64,
    pub(super) map: Option<Box<super::space_map::Map>>,
}

impl Tab {
    pub(super) fn status_text(&self) -> Option<&str> {
        self.status.as_ref().map(|message| message.text.as_str())
    }

    pub(super) fn notice(&mut self, text: impl AsRef<str>) {
        self.set_status(text.as_ref(), false);
    }

    pub(super) fn status_error(&mut self, text: impl AsRef<str>) {
        self.set_status(text.as_ref(), true);
    }

    fn set_status(&mut self, message: &str, error: bool) {
        let text = crate::redact::passwords(&crate::i18n::localize(message)).into_owned();
        self.status = Some(Status { text, error, issued: Instant::now(), waiting: false });
    }

    pub(super) fn waiting_notice(&mut self) {
        self.status = Some(Status { text: crate::i18n::S::UiJobWaitingDrive.t().to_owned(), error: false, issued: Instant::now(), waiting: true });
    }

    pub(super) fn new(id: TabId, at: Location, view_spec: ViewSpec) -> Self {
        Self {
            id,
            last_used: 0,
            map: None,
            view_loc: at.clone(),
            trail: at.clone(),
            ghosts: Vec::new(),
            history: History::new(at),
            gen: 0,
            cancel: GenToken::default(),
            slot: Arc::default(),
            watching: None,
            view_spec,
            suspended_tag_sort: false,
            suspended_tag_group: false,
            columns: Columns::default(),
            props: Default::default(),
            mode: LayoutMode::default(),
            look: LayoutMode::default(),
            sizes: Sizes::default(),
            fit_pending: false,
            fit_keeps_name: false,
            fit_column: None,
            loading: None,
            sizing: (0, FxHashSet::default()),
            recount: Recount::default(),
            sizes_cancel: GenToken::default(),
            view: None,
            network_listing: false,
            network_cache: VecDeque::new(),
            discovered_servers: None,
            status: None,
            live_off: None,
            discovery: super::network::DiscoveryCheck::default(),
            undo: None,
            pending_diffs: VecDeque::new(),
            crumbs: Vec::new(),
            stats: LoadStats::default(),
            scroll: 0.0,
            scroll_target: 0.0,
            scroll_x: 0.0,
            panes_back: 0.0,
            reveal_pending: false,
            properties_due: false,
            motion: TabMotion::default(),
            type_ahead: String::new(),
            type_ahead_at: None,
            filter: None,
            panes: Vec::new(),
            git: None,
            git_stale: false,
            zoom: 0,
            subfolders: false,
            deep_search: None,
            deep_gen: 0,
            tree: TreeState::default(),
            hidden_types: FxHashSet::default(),
            retain_filter: false,
            picture_scan: None,
        }
    }

    pub fn location(&self) -> &Location {
        self.history.current()
    }

    pub(super) fn lists_subfolders(&self) -> bool {
        let path = self.location().path();
        self.location().provider() == ProviderId::Local && path.is_file_system() || crate::archive::split(path).is_some()
    }

    pub(super) fn deep(&self) -> bool {
        self.lists_subfolders() && (self.subfolders || self.deep_search.is_some())
    }

    pub(super) fn flat_spec(&self) -> ViewSpec {
        ViewSpec { deep: false, tree: false, ..self.view_spec }
    }

    pub(super) fn map_shown(&self) -> bool {
        self.map.as_ref().is_some_and(|m| m.shows(self.location(), self.history.back_list().len()))
    }

    pub(super) fn paged(&self) -> bool {
        self.location().is_home_page() || self.map_shown()
    }

    pub fn title(&self) -> String {
        let mut s = match self.crumbs.last() {
            Some((label, _)) => label.clone(),
            None => crate::redact::passwords(&name::display(self.location().file_name())).into_owned(),
        };
        if self.deep() {
            s.push_str(SUBFOLDERS_MARK);
        }
        if self.map_shown() {
            return crate::tr!(crate::i18n::S::SpaceMapTab, name = s);
        }
        s
    }

    pub(super) fn load(&mut self, gen: u64, select: Option<EntryKey>, restore: Option<crate::nav::Restore>, case: CaseMode, now: Instant, fx: &mut Vec<Effect>) {
        self.gen = gen;
        self.picture_scan = None;
        self.network_listing = false;
        self.discovered_servers = None;
        self.cancel.set(gen);
        self.stop_sizes();
        let loc = self.location().clone();
        self.discovery = super::network::DiscoveryCheck::default();
        if loc != self.view_loc {
            if !self.retain_filter {
                self.reset_filter();
            }
            self.save_tree_paths();
            self.tree.reset();
            self.hidden_types.clear();
        }
        self.tree.drop_probes();
        self.tree.awaited = None;
        if self.view_spec.sort.field == SortField::Origin && !loc.is_recycle_bin() {
            self.view_spec.sort = SortSpec::default();
        }
        if self.view_spec.group.field == GroupField::Origin && !loc.is_recycle_bin() {
            self.view_spec.group = GroupSpec::default();
        }
        let provider = loc.provider();
        if let Some(old) = self.watching.take().filter(|p| *p != provider) {
            fx.push(Effect::Provider { provider: old, req: ProviderRequest::Watch { tab: self.id, gen, path: None } });
        }
        self.watching = Some(provider.clone());
        let intent = self.view.as_ref().map_or(0, DirView::intent);
        self.loading = Some(Loading { gen, since: now, select, restore, scanned: 0, note: None, properties: false, retries: 0, retry_at: None, intent, scroll: self.scroll_target });
        self.pending_diffs.clear();
        self.status = None;
        self.live_off = None;
        self.crumbs = loc.crumbs();
        self.follow_trail();
        self.stats = LoadStats::default();
        self.keep_git_root();
        let path = loc.path().clone();
        if self.paged() || super::network::network_address(&path).is_some() {
            fx.push(Effect::Provider { provider, req: ProviderRequest::Watch { tab: self.id, gen, path: None } });
            let empty = DirSnapshot { gen, path, listing: Listing::default(), keys: SortKeys::new(case), order: Vec::new(), view: self.view_spec, done: true, error: None, elapsed: Duration::ZERO };
            let cached = self.network_cache.iter().find(|snap| snap.path == empty.path);
            let snap = cached.map_or(empty, |snap| DirSnapshot { gen, ..(**snap).clone() });
            return self.slot.publish(Arc::new(snap));
        }
        self.request_listing(case, fx);
    }

    fn request_listing(&self, case: CaseMode, fx: &mut Vec<Effect>) {
        let loc = self.location();
        let (provider, path, gen) = (loc.provider(), loc.path().clone(), self.gen);
        if self.mode == LayoutMode::Adaptive {
            self.slot.ask_kind(gen);
        }
        fx.push(Effect::Provider { provider: provider.clone(), req: ProviderRequest::Watch { tab: self.id, gen, path: Some(path.clone()) } });
        fx.push(Effect::Provider { provider, req: ProviderRequest::List { tab: self.id, gen, path, view: self.view_spec, case, out: self.slot.clone(), cancel: self.cancel.clone() } });
    }

    pub(super) fn defer_unavailable(&mut self, snap: &DirSnapshot, now: Instant) -> Option<Instant> {
        if snap.gen != self.gen || !snap.done || !snap.listing.is_empty() || !snap.error.as_ref().is_some_and(|e| e.kind == FsErrorKind::Unavailable && !matches!(e.code, NO_NETWORK_BROWSER_CODE | NOT_RESPONDING_CODE)) {
            return None;
        }
        let loading = self.loading.as_mut()?;
        let delay = *LIST_RETRY_DELAYS.get(loading.retries)?;
        let at = *loading.retry_at.get_or_insert(now + delay);
        Some(at)
    }

    pub(super) fn retry_listing(&mut self, gen: u64, case: CaseMode, fx: &mut Vec<Effect>) {
        let Some(loading) = self.loading.as_mut() else { return };
        loading.retry_at = None;
        loading.retries += 1;
        loading.gen = gen;
        loading.scanned = 0;
        loading.note = None;
        self.gen = gen;
        self.cancel.set(gen);
        self.pending_diffs.clear();
        self.live_off = None;
        if self.network_listing {
            self.list_network(case, fx);
        } else {
            self.request_listing(case, fx);
        }
    }

    pub(super) fn listing_error(&self) -> Option<&FsError> {
        self.view.as_ref().filter(|v| v.snap().gen == self.gen && v.total_rows() == 0)?.snap().error.as_ref()
    }

    pub(super) fn list_network(&mut self, case: CaseMode, fx: &mut Vec<Effect>) {
        self.network_listing = true;
        let path = self.location().path().clone();
        fx.push(Effect::Provider { provider: ProviderId::Local, req: ProviderRequest::List { tab: self.id, gen: self.gen, path, view: self.view_spec, case, out: self.slot.clone(), cancel: self.cancel.clone() } });
    }

    pub(super) fn shutdown(&mut self, fx: &mut Vec<Effect>) {
        self.cancel.set(u64::MAX);
        self.stop_sizes();
        if let Some(p) = self.watching.take() {
            fx.push(Effect::Provider { provider: p, req: ProviderRequest::Watch { tab: self.id, gen: self.gen, path: None } });
        }
    }

    pub(super) fn on_snapshot(&mut self, snap: Arc<DirSnapshot>, clock: crate::query_attrs::Clock, tags: &[crate::tags::Tag]) -> bool {
        if snap.gen != self.gen {
            return false;
        }
        if self.network_listing && snap.done && snap.error.is_none() {
            self.network_cache.retain(|old| old.path != snap.path);
            self.network_cache.push_front(snap.clone());
            self.network_cache.truncate(16);
        }
        if self.stats.first.is_none() {
            self.stats.first = Some(snap.elapsed);
        }
        self.stats.entries = snap.listing.len();
        if let Some(e) = &snap.error {
            self.status_error(e.to_string());
        }
        let done = snap.done;
        let stale_view = snap.view != self.view_spec || self.view_spec.sort.field == crate::sort::SortField::GitHash;
        match &mut self.view {
            Some(v) if v.snap().gen == snap.gen => {
                v.replace(snap);
                self.tree.loaded.clear();
            }
            _ => {
                self.follow_user();
                self.save_tree_paths();
                let intent = self.view.as_ref().map(DirView::intent);
                let mut view = DirView::new(snap);
                if let Some(l) = &mut self.loading {
                    l.intent = intent.unwrap_or(l.intent);
                    view.carry_intent(l.intent);
                }
                self.view = Some(view);
                if self.view_loc != *self.location() {
                    (self.scroll_x, self.panes_back) = (0.0, 0.0);
                }
                self.view_loc = self.location().clone();
                self.scroll = 0.0;
                self.scroll_target = 0.0;
                self.refilter_view(clock, tags);
                self.tree.loaded.clear();
                self.apply_shape();
            }
        }
        let Some(v) = &mut self.view else { return false };
        if self.view_spec.sort.field == crate::sort::SortField::GitHash {
            v.set_git(self.git.clone());
        }
        if let Some(l) = self.loading.as_mut() {
            if v.intent() != l.intent {
                l.select = None;
            }
            if let Some(key) = &l.select {
                let listing = v.listing();
                let found = (l.scanned..listing.len() as u32).find(|&i| key.names(listing, i) && v.is_visible(i));
                l.scanned = listing.len() as u32;
                if let Some(i) = found {
                    v.unmark();
                    v.focus = Some(i);
                    v.anchor = Some(i);
                    v.mark(i, true);
                    l.select = None;
                    self.reveal_pending = true;
                    self.properties_due = std::mem::take(&mut l.properties);
                }
            }
        }
        if done {
            let kept = self.loading.take().filter(|l| l.intent == v.intent());
            let (select, restore) = kept.map_or((None, None), |l| (l.select, l.restore));
            let mut awaited = Awaited { keys: Vec::new(), focus: select, intent: v.intent(), scroll: self.scroll_target };
            awaited.keys.extend(awaited.focus.clone());
            if let Some(r) = restore {
                if r.has_names() {
                    v.unmark();
                    let mut keys = r.select;
                    let focus = r.focus.is_some();
                    keys.extend(r.focus);
                    let mut found = v.locate(&keys);
                    let focused = if focus { found.pop().flatten() } else { None };
                    if focus && focused.is_none() {
                        awaited.focus = keys.pop();
                    }
                    found.iter().flatten().for_each(|&i| v.mark(i, true));
                    if let Some(i) = focused.or_else(|| found.iter().flatten().next().copied()) {
                        v.focus = Some(i);
                        v.anchor = Some(i);
                    }
                    awaited.keys.extend(keys.into_iter().zip(&found).filter(|(_, i)| i.is_none()).map(|(key, _)| key));
                }
                if self.scroll_target == 0.0 {
                    self.scroll = r.scroll;
                    self.scroll_target = r.scroll_target;
                }
                awaited.scroll = self.scroll_target;
            }
            awaited.keys.retain(EntryKey::is_nested);
            awaited.focus.take_if(|key| !key.is_nested());
            if self.mode == LayoutMode::Tree && (!awaited.keys.is_empty() || awaited.focus.is_some()) {
                self.tree.awaited = Some(awaited);
            }
            if v.snap().view.deep {
                self.deep_gen = v.snap().gen;
            }
            self.stats.done = Some(v.snap().elapsed);
            self.relabel_crumbs();
            self.check_trail();
        }
        done && stale_view
    }

    pub(super) fn apply_diffs(&mut self) -> bool {
        let Some(v) = self.view.as_mut().filter(|v| v.snap().done) else { return false };
        if self.loading.is_some() || self.pending_diffs.is_empty() {
            return false;
        }
        if v.listing().nested > 0 || v.tree_open().is_some_and(|open| !open.is_empty()) || !self.tree.saved_open_is_empty() {
            let removed = self.pending_diffs.iter().filter(|c| c.kind == ChangeKind::Removed);
            let gone = removed.filter(|c| v.find(&c.name).is_some_and(|i| v.listing().entries[i as usize].is_dir())).map(|c| c.name.clone()).collect::<FxHashSet<_>>();
            if !gone.is_empty() {
                self.forget_branches(&gone);
            }
        }
        let Some(v) = self.view.as_mut() else { return false };
        let changed: Vec<Vec<u8>> = if self.props.is_idle() { Vec::new() } else { self.pending_diffs.iter().map(|c| c.name.clone()).collect() };
        let counted: Vec<u32> = if self.sizing.1.is_empty() { Vec::new() } else { self.pending_diffs.iter().filter_map(|c| v.find(&c.name)).collect() };
        self.reveal_pending |= v.apply_all(self.pending_diffs.drain(..));
        for name in changed {
            let at = v.find(&name);
            self.props.forget(&name, at);
        }
        self.count_again(&counted);
        self.check_trail();
        true
    }

    pub(super) fn relabel_crumbs(&mut self) -> bool {
        let loc = self.location();
        if loc.path().kind() != crate::path::PathKind::Drive || library::is_library(loc.path()) {
            return false;
        }
        let crumbs = loc.crumbs();
        if crumbs == self.crumbs {
            return false;
        }
        self.crumbs = crumbs;
        self.follow_trail();
        true
    }

    pub(super) fn crumb(&self, i: usize) -> Option<&(String, Location)> {
        self.crumbs.get(i).or_else(|| self.ghosts.get(i.checked_sub(self.crumbs.len())?))
    }

    pub(super) fn follow_trail(&mut self) {
        let here = self.location().clone();
        if !std::iter::successors(Some(self.trail.clone()), Location::parent).any(|l| l == here) {
            self.trail = here.clone();
        }
        let mut ghosts = if self.trail == here { Vec::new() } else { self.trail.crumbs() };
        self.ghosts = ghosts.split_off(here.crumbs().len().min(ghosts.len()));
    }

    pub(super) fn drop_trail(&mut self) {
        self.trail = self.location().clone();
        self.ghosts.clear();
    }

    fn check_trail(&mut self) {
        let Some(name) = self.ghosts.first().map(|g| g.1.file_name().to_vec()) else { return };
        let here = self.history.current();
        let Some(v) = self.view.as_mut().filter(|v| v.snap().done && v.snap().error.is_none() && self.view_loc == *here) else { return };
        let folder = |l: &Listing, i: u32| l.entries[i as usize].attrs & (attr::DIR | attr::DELETED) == attr::DIR;
        let exact = v.find(&name).is_some_and(|i| folder(v.listing(), i));
        let wanted = name::display(&name).to_lowercase();
        let l = v.listing();
        if !exact && !(0..l.len() as u32).any(|i| folder(l, i) && name::display(l.name(i)).chars().flat_map(char::to_lowercase).eq(wanted.chars())) {
            self.drop_trail();
        }
    }

    pub(super) fn focused_name(&self) -> Option<Vec<u8>> {
        let v = self.view.as_ref()?;
        let i = v.focus.filter(|&i| v.listing().is_root(i))?;
        Some(v.listing().name(i).to_vec())
    }

    pub(super) fn capture(&self) -> Option<crate::nav::Restore> {
        self.view.as_ref().filter(|v| v.snap().done)?;
        self.capture_shown()
    }

    fn capture_shown(&self) -> Option<crate::nav::Restore> {
        let v = self.view.as_ref().filter(|_| self.view_loc == *self.location())?;
        let mut select: Vec<EntryKey> = v.selected().take(crate::nav::MAX_RESTORED_NAMES).map(|i| v.listing().key(i)).collect();
        let mut focus = v.focus.map(|i| v.listing().key(i));
        let mut scroll = (self.scroll, self.scroll_target);
        if let Some(awaited) = self.tree.awaited.as_ref().filter(|a| a.intent == v.intent()) {
            select.extend(awaited.keys.iter().cloned());
            focus = awaited.focus.clone().or(focus);
            scroll = (scroll.0.max(awaited.scroll), scroll.1.max(awaited.scroll));
        }
        Some(crate::nav::Restore::capped(select, focus, scroll.0, scroll.1))
    }

    fn user_moved(&self) -> bool {
        self.view_loc == *self.location() && self.loading.as_ref().zip(self.view.as_ref()).is_some_and(|(l, v)| v.intent() != l.intent)
    }

    fn follow_user(&mut self) {
        let shown = if self.user_moved() { self.capture_shown() } else { None };
        let (here, at) = (self.view.is_some() && self.view_loc == *self.location(), (self.scroll, self.scroll_target));
        let Some(l) = self.loading.as_mut() else { return };
        if shown.is_some() {
            l.select = None;
            l.restore = shown;
        } else if let Some(r) = l.restore.as_mut().filter(|_| here && at.1 != l.scroll) {
            (r.scroll, r.scroll_target) = at;
        }
    }

    pub(super) fn keep_place(&mut self) -> Kept {
        self.follow_user();
        let shown = self.capture();
        let Some(l) = self.loading.take() else { return Kept { select: None, restore: shown, properties: false } };
        let restore = if l.select.is_some() { l.restore } else { shown.or(l.restore) };
        Kept { select: l.select, restore, properties: l.properties }
    }

    pub(super) fn selection(&self) -> Vec<u32> {
        let Some(v) = &self.view else { return Vec::new() };
        let mut sel: Vec<u32> = v.selected().collect();
        if sel.is_empty() {
            sel.extend(v.focus);
        }
        sel
    }

    pub fn rows(&self) -> usize {
        self.view.as_ref().map_or(0, |v| v.rows().len())
    }

    pub(super) fn move_focus(&mut self, delta: isize, m: Mods) {
        let Some(v) = &self.view else { return };
        let n = v.rows().len();
        if n == 0 {
            return;
        }
        let cur = v.focus.and_then(|f| v.row_of(f)).map(|r| r as isize);
        let base = cur.unwrap_or(if delta < 0 { n as isize } else { -1 });
        let row = base.saturating_add(delta).clamp(0, n as isize - 1) as usize;
        self.focus_row(row, m);
    }

    pub(super) fn typing(&self, now: Instant) -> bool {
        self.type_ahead_at.is_some_and(|t| now.duration_since(t) <= TYPE_AHEAD_RESET)
    }

    pub(super) fn type_ahead(&mut self, c: char, now: Instant) -> bool {
        if self.type_ahead_at.is_some_and(|t| now.duration_since(t) > TYPE_AHEAD_RESET) {
            self.type_ahead.clear();
        }
        self.type_ahead_at = Some(now);
        self.type_ahead.push(c);
        let Some(v) = &mut self.view else { return false };
        let n = v.rows().len();
        if n == 0 {
            return false;
        }
        let first = self.type_ahead.chars().next().unwrap_or(c);
        let count = self.type_ahead.chars().count();
        let repeated = count > 1 && self.type_ahead.chars().all(|c| c == first);
        let cur = v.focus.and_then(|f| v.row_of(f));
        let find = |needle: &str, start: usize, v: &DirView| -> Option<usize> { (0..n).map(|k| (start + k) % n).find(|&r| name::starts_with_ci(v.listing().label(v.rows()[r]), needle)) };
        let single = first.to_string();
        let next = cur.map_or(0, |r| r + 1);
        let found = if count == 1 { find(&single, next, v) } else { find(&self.type_ahead, cur.unwrap_or(0), v).or_else(|| if repeated { find(&single, next, v) } else { None }) };
        let Some(r) = found else { return false };
        let i = v.rows()[r];
        v.clear_selection();
        v.set_selected(i, true);
        v.focus = Some(i);
        v.anchor = Some(i);
        true
    }

    pub(super) fn sizing(&self, i: u32) -> bool {
        self.sizing.0 == self.gen && self.sizing.1.contains(&i)
    }

    pub(super) fn count_again(&mut self, changed: &[u32]) {
        for &i in changed.iter().filter(|&&i| self.sizing.0 == self.gen && self.sizing.1.contains(&i)) {
            if let Some(v) = self.view.as_mut().filter(|v| v.listing().entries[i as usize].attrs & attr::DELETED == 0) {
                v.recount_later(i);
            }
        }
    }

    pub(super) fn stop_sizes(&mut self) {
        self.sizes_cancel.set(u64::MAX);
        self.sizes_cancel = GenToken::default();
        let counted = std::mem::take(&mut self.sizing.1);
        if let Some(v) = self.view.as_mut().filter(|v| v.snap().gen == self.sizing.0) {
            v.recount_cancelled(counted);
        }
        self.recount = Recount::default();
    }

    pub(super) fn size_items(&self, stale: bool) -> Vec<(u32, Vec<u8>)> {
        let Some(v) = &self.view else { return Vec::new() };
        let l = v.listing();
        v.rows()
            .iter()
            .filter(|&&i| {
                let e = &l.entries[i as usize];
                let wanted = e.attrs & attr::SIZE_KNOWN == 0 || stale && v.stale_sizes().contains(&i);
                e.is_dir() && e.attrs & (attr::LINK | attr::VOLUME) == 0 && wanted && !self.sizing(i)
            })
            .map(|&i| {
                let mut rel = Vec::new();
                crate::view::rel_path(l, i, v.separator(), &mut rel);
                rel.iter_mut().filter(|b| **b == 0).for_each(|b| *b = b'/');
                (i, rel)
            })
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TreeFold {
    pub line: usize,
    pub lines: isize,
    pub parent: u32,
    pub since: Instant,
}

pub(super) const RESIZE: Duration = Duration::from_millis(140);

type ColumnWidths = smallvec::SmallVec<[(super::Column, f32); 32]>;

impl TabMotion {
    pub fn column_widths(&mut self, kinds: &'static [super::Column], columns: &Columns, scale: f32, animate: bool, now: Instant) -> (ColumnWidths, bool) {
        let width = |c| if columns.shown(c) { (columns.width(c) * scale).round() } else { 0.0 };
        if self.kinds != kinds || self.order != columns.order {
            if self.kinds != kinds {
                self.kinds = kinds;
                self.widths.clear();
            }
            self.order = columns.order;
            self.widths = columns
                .ordered(kinds)
                .into_iter()
                .map(|c| {
                    let tween = self.widths.iter().find(|x| x.0 == c).map_or_else(|| super::widgets::Tween::at(width(c)), |x| x.1);
                    (c, tween)
                })
                .collect();
        }
        let mut moving = false;
        let mut out = ColumnWidths::new();
        for (c, tw) in &mut self.widths {
            let c = *c;
            let w = width(c);
            moving |= tw.aim(w, animate, now, RESIZE);
            let v = tw.value(now, RESIZE).round();
            if c == super::Column::Name || v >= 1.0 {
                out.push((c, v));
            }
        }
        (out, moving)
    }
}

#[derive(Default)]
pub(super) struct TabMotion {
    pub sort: Option<crate::sort::SortField>,
    pub sort_turn: super::widgets::Tween,
    pub sort_born: Option<Instant>,
    widths: Vec<(super::Column, super::widgets::Tween)>,
    kinds: &'static [super::Column],
    order: [u8; super::ORDERED],
    pub fold: Option<TreeFold>,
    pub fold_parent: Option<u32>,
}
