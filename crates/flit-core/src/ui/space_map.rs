mod group;
mod layout;
mod paint;
mod report;

pub use report::{Batch, Report, Totals, DIR, FIRST_EXTENSION, NO_EXTENSION, RARE_EXTENSION};

use super::field::is_menu_key;
use super::sidebar::PlaceCmd;
use super::tooltip::TipText;
use super::{App, Drag, Effect, Focus, Hit, Route};
use crate::a11y::{Role, Tree as A11yTree};
use crate::i18n::{P, S};
use crate::input::{Key, Mods, MouseButton};
use crate::location::{Location, ProviderId};
use crate::open::OpenTarget;
use crate::path::{outermost, FsPath, PathKind};
use crate::provider::{FileOp, OpCtl, OpReport, ProviderRequest};
use crate::render::Rect;
use layout::Tile;
use report::Digest;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const LIVE_LAYOUT: Duration = Duration::from_millis(250);
const LAYOUT_SHARE: u32 = 8;
const LIST_WHEEL_ROWS: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Side {
    #[default]
    Tree,
    Kinds,
    Files,
}

impl Side {
    const ALL: [Side; 3] = [Side::Tree, Side::Kinds, Side::Files];

    fn beside(self, step: isize) -> Self {
        let at = Self::ALL.iter().position(|&s| s == self).unwrap_or(0) as isize;
        Self::ALL[(at + step).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Spot {
    Canvas,
    List,
    Tile(u32),
    Rest(u32),
    Row(u32),
    File(u32),
    Kind(u16),
    Side(Side),
    Crumb(u32),
    Up,
    Metric,
    Scan,
    Close,
    Open,
    Show,
    Delete,
    Thumb,
    Track,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum MapCmd {
    Zoom(u32),
    Show(u32),
    Open(u32),
    Copy,
    Delete,
    Up,
    Rescan,
    Metric,
}

#[derive(Clone, PartialEq, Debug)]
enum State {
    Scanning,
    Done,
    Stopped,
    Failed(String),
}

#[derive(Default)]
struct View {
    root: u32,
    focus: u32,
    anchor: u32,
    marks: BTreeSet<u32>,
    opened: u32,
    side: Side,
    only: Option<u16>,
    kind_at: usize,
    offset: usize,
    rows: usize,
    row_h: f32,
    reveal: bool,
    fine: bool,
    area: Rect,
    scale: f32,
    canvas: Rect,
    tabs: Rect,
    list: Rect,
    track: Rect,
    thumb: Rect,
    tiles: Vec<Tile>,
    shown: Vec<(Rect, Spot, usize)>,
    controls: Vec<(Rect, Spot)>,
    pointer: (f32, f32),
}

pub(super) struct Map {
    id: u64,
    ctl: OpCtl,
    path: FsPath,
    depth: usize,
    state: State,
    volume: Option<(u64, u64)>,
    hidden: u64,
    report: Report,
    fresh: Option<Report>,
    draft: bool,
    digest: Digest,
    digest_due: bool,
    view: View,
    stale: bool,
    laid: Option<Instant>,
    pace: Duration,
}

impl Drop for Map {
    fn drop(&mut self) {
        self.ctl.cancel();
    }
}

fn size(bytes: u64, decimal: bool) -> String {
    let mut s = String::new();
    crate::fmt::size_in(&mut s, bytes, decimal);
    s
}

fn percent(part: u64, whole: u64) -> String {
    let mut out = String::new();
    crate::i18n::decimal(&mut out, part as f64 * 100.0 / whole.max(1) as f64, 1);
    out + "%"
}

impl Report {
    fn label(&self, id: u32, end: u32) -> String {
        let mut s = crate::name::display(self.name(id)).into_owned();
        for next in self.trail(end, id) {
            s.push('/');
            s.push_str(&crate::name::display(self.name(next)));
        }
        if self.is_dir(id) {
            s.push('/');
        }
        s
    }

    fn kind_label(&self, k: u16) -> String {
        match k {
            NO_EXTENSION => S::SpaceMapNone.t().into(),
            RARE_EXTENSION => S::SpaceMapRare.t().into(),
            _ => format!(".{}", self.extension(k)),
        }
    }
}

impl Map {
    fn new(id: u64, path: FsPath, depth: usize, volume: Option<(u64, u64)>) -> Self {
        Self { id, ctl: OpCtl::new(None), path, depth, state: State::Scanning, volume, hidden: 0, report: Report::new(), fresh: None, draft: false, digest: Digest::default(), digest_due: true, view: View::default(), stale: true, laid: None, pace: Duration::ZERO }
    }

    pub(super) fn shows(&self, loc: &Location, depth: usize) -> bool {
        self.depth == depth && loc.to_windows().is_some_and(|p| p == self.path)
    }

    fn scanning(&self) -> bool {
        self.state == State::Scanning
    }

    fn changed(&mut self) {
        self.stale = true;
        self.digest_due = true;
    }

    fn full_path(&self, id: u32) -> FsPath {
        self.report.path(&self.path, id)
    }

    fn picked(&self) -> Vec<u32> {
        let marks = &self.view.marks;
        marks.iter().copied().filter(|&id| self.report.trail(id, 0).iter().all(|up| *up == id || !marks.contains(up))).collect()
    }

    fn picked_total(&self) -> Totals {
        self.picked().into_iter().fold(Totals::default(), |mut sum, id| {
            sum.add(self.report.totals(id));
            sum
        })
    }

    fn settle(&mut self) {
        let Map { report, view: v, .. } = self;
        if !report.attached(v.root) {
            v.root = 0;
        }
        v.marks.retain(|&id| report.attached(id) && report.within(id, v.root));
        if !report.attached(v.focus) || !report.within(v.focus, v.root) {
            v.focus = 0;
        }
        if !report.attached(v.anchor) {
            v.anchor = 0;
        }
        if !report.attached(v.opened) || !report.within(v.opened, v.root) {
            v.opened = v.root;
        }
    }

    fn zoom(&mut self, root: u32, select: u32) {
        let v = &mut self.view;
        (v.root, v.opened, v.fine, v.offset) = (root, root, false, 0);
        v.marks.clear();
        self.pick(select);
        self.changed();
    }

    fn pick(&mut self, id: u32) {
        let v = &mut self.view;
        v.marks.clear();
        if id != 0 {
            v.marks.insert(id);
        }
        (v.focus, v.anchor, v.reveal, self.stale) = (id, id, true, true);
    }

    fn up(&mut self) -> bool {
        let root = self.view.root;
        if root == 0 {
            return std::mem::take(&mut self.view.fine).then(|| self.stale = true).is_some();
        }
        self.zoom(self.report.item(root).parent, root);
        true
    }

    fn enter(&mut self, id: u32) -> bool {
        if id == 0 || !self.report.is_dir(id) || self.report.children(id).is_empty() {
            return false;
        }
        let end = self.report.chain(id);
        self.zoom(end, 0);
        true
    }

    fn turn(&mut self, side: Side) {
        let v = &mut self.view;
        if v.side == side && side == Side::Files {
            v.only = None;
        }
        (v.side, v.offset, v.reveal) = (side, 0, true);
        self.changed();
    }

    fn highlight(&mut self, k: u16) {
        self.view.kind_at = self.digest.kinds.iter().position(|sum| sum.kind == k).unwrap_or(0);
        self.view.only = (self.view.only != Some(k)).then_some(k);
        self.digest_due = true;
    }

    fn list_files(&mut self, k: u16) {
        self.view.only = Some(k);
        self.view.side = Side::Files;
        (self.view.offset, self.view.reveal) = (0, false);
        self.changed();
    }

    fn open_to(&mut self, id: u32) {
        let folder = if self.report.is_dir(id) && !self.report.children(id).is_empty() { id } else { self.report.item(id).parent };
        self.view.opened = if folder == u32::MAX { self.view.root } else { folder };
    }

    fn listed(&self, at: usize) -> Option<u32> {
        match self.view.side {
            Side::Tree => self.report.tree(self.view.root, self.view.opened).at(at).map(|(id, _)| id),
            Side::Files => self.digest.top.get(at).copied(),
            Side::Kinds => None,
        }
    }

    fn position(&self, id: u32) -> Option<usize> {
        match self.view.side {
            Side::Tree => self.report.tree(self.view.root, self.view.opened).find(id),
            Side::Files => self.digest.top.iter().position(|&n| n == id),
            Side::Kinds => None,
        }
    }

    fn click(&mut self, id: u32, m: Mods, tile: bool) {
        if m.shift && !tile {
            if let (Some(a), Some(b)) = (self.position(self.view.anchor), self.position(id)) {
                let ids: Vec<u32> = (a.min(b)..=a.max(b)).filter_map(|at| self.listed(at)).collect();
                if !m.ctrl {
                    self.view.marks.clear();
                }
                self.view.marks.extend(ids);
                self.view.focus = id;
                return;
            }
        }
        if m.ctrl || m.shift {
            if !self.view.marks.remove(&id) {
                self.view.marks.insert(id);
            }
            (self.view.focus, self.view.anchor) = (id, id);
        } else {
            let known = self.view.focus == id;
            self.pick(id);
            self.view.reveal = tile;
            if !tile && self.view.side == Side::Tree && self.report.is_dir(id) {
                self.view.opened = if known && self.view.opened == id { self.report.item(id).parent } else { id };
            }
        }
        if tile {
            if self.view.side != Side::Tree {
                self.turn(Side::Tree);
            }
            self.open_to(id);
            self.view.reveal = true;
        }
        self.stale = true;
    }

    fn hit(&self, x: f32, y: f32) -> Option<Spot> {
        let v = &self.view;
        if !v.area.contains(x, y) {
            return None;
        }
        if let Some((_, spot)) = v.controls.iter().find(|(r, _)| r.contains(x, y)) {
            return Some(*spot);
        }
        if v.thumb.contains(x, y) {
            return Some(Spot::Thumb);
        }
        if v.track.contains(x, y) {
            return Some(Spot::Track);
        }
        if v.list.contains(x, y) {
            return Some(v.shown.iter().find(|(r, ..)| r.contains(x, y)).map_or(Spot::List, |(_, spot, _)| *spot));
        }
        let tile = v.tiles.iter().rfind(|t| t.r.contains(x, y));
        Some(tile.map_or(Spot::Canvas, |t| if t.rest.is_some() { Spot::Rest(t.id) } else { Spot::Tile(t.id) }))
    }

    fn rect(&self, spot: Spot) -> Option<Rect> {
        let v = &self.view;
        match spot {
            Spot::Tile(_) | Spot::Rest(_) => Some(Rect::new(v.pointer.0, v.pointer.1, 1.0, (18.0 * v.scale).round())),
            _ => v.controls.iter().find(|(_, s)| *s == spot).map(|(r, _)| *r).or_else(|| v.shown.iter().find(|(_, s, _)| *s == spot).map(|(r, ..)| *r)),
        }
    }

    fn enabled(&self, spot: Spot) -> bool {
        match spot {
            Spot::Up => self.view.root != 0 || self.view.fine,
            Spot::Open | Spot::Show => self.view.focus != 0,
            Spot::Delete => !self.view.marks.is_empty(),
            _ => true,
        }
    }

    fn step(&mut self, key: Key, m: Mods) {
        let n = self.rows_total();
        let at = if self.view.side == Side::Kinds { self.view.only.is_some().then_some(self.view.kind_at) } else { self.position(self.view.focus) };
        let page = self.view.rows.max(1);
        let Some(last) = n.checked_sub(1) else { return };
        let next = match (key, at) {
            (Key::Home, _) => 0,
            (Key::End, _) => last,
            (_, None) => 0,
            (Key::Up, Some(at)) => at.saturating_sub(1),
            (Key::PageUp, Some(at)) => at.saturating_sub(page),
            (Key::PageDown, Some(at)) => (at + page).min(last),
            (_, Some(at)) => (at + 1).min(last),
        };
        if self.view.side == Side::Kinds {
            self.view.kind_at = next;
            self.view.only = self.digest.kinds.get(next).map(|sum| sum.kind);
        } else if let Some(id) = self.listed(next) {
            if m.ctrl {
                self.view.focus = id;
            } else if m.shift {
                self.click(id, m, false);
            } else {
                self.pick(id);
            }
        }
        (self.view.reveal, self.stale) = (true, true);
    }

    fn sideways(&mut self, right: bool) {
        let (focus, root) = (self.view.focus, self.view.root);
        if self.view.side != Side::Tree || focus == 0 {
            return;
        }
        let open = self.report.within(self.view.opened, focus);
        if right {
            if self.report.is_dir(focus) && !self.report.children(focus).is_empty() {
                if open {
                    self.report.sort(focus);
                    let first = self.report.children(focus)[0];
                    self.pick(first);
                } else {
                    self.view.opened = focus;
                }
            }
        } else if open && self.view.opened != root {
            self.view.opened = self.report.item(focus).parent;
        } else {
            let parent = self.report.item(focus).parent;
            if parent != root {
                self.pick(parent);
            }
        }
        (self.view.reveal, self.stale) = (true, true);
    }

    fn collect(&mut self, batch: Batch) {
        match &mut self.fresh {
            Some(fresh) => fresh.apply(batch),
            None => {
                self.report.apply(batch);
                self.digest_due = true;
            }
        }
    }

    fn follow(&mut self, old: &Report) {
        let base = self.path.clone();
        let v = &self.view;
        let find = |id: u32| if id == 0 { Some(0) } else { self.report.find(&base, &old.path(&base, id)) };
        let (root, opened, focus) = (find(v.root).unwrap_or(0), find(v.opened), find(v.focus).unwrap_or(0));
        let marks = v.marks.iter().filter_map(|&id| find(id)).collect();
        let only = v.only.and_then(|k| self.report.kind_of(old.extension(k)).or(Some(k).filter(|&k| k < FIRST_EXTENSION)));
        let v = &mut self.view;
        (v.root, v.opened, v.focus, v.anchor, v.marks, v.only) = (root, opened.unwrap_or(root), focus, focus, marks, only);
    }

    fn adopt(&mut self) {
        if let Some(mut fresh) = self.fresh.take() {
            fresh.logical = self.report.logical;
            let old = std::mem::replace(&mut self.report, fresh);
            self.follow(&old);
        }
        self.draft = false;
    }

    fn drop_missing(&mut self, gone: &[u32]) {
        for &id in gone {
            if !self.report.attached(id) {
                continue;
            }
            let path = self.full_path(id);
            if let Some(fresh) = &mut self.fresh {
                if let Some(same) = fresh.find(&self.path, &path) {
                    fresh.remove(same);
                }
            }
            if self.report.within(self.view.root, id) {
                self.view.root = self.report.item(id).parent;
                self.view.opened = self.view.root;
            }
            self.report.remove(id);
        }
        self.changed();
    }

    fn note(&self, decimal: bool) -> String {
        if let State::Failed(e) = &self.state {
            return e.clone();
        }
        let counted = self.fresh.as_ref().unwrap_or(&self.report);
        let mut parts = Vec::new();
        if self.scanning() {
            let whole = if self.fresh.is_some() { self.report.item(0).disk } else { self.volume.map_or(0, |(total, free)| total.saturating_sub(free)) };
            let part = (whole > 0).then(|| (counted.item(0).disk as f64 * 100.0 / whole as f64).min(99.0) as u64);
            let word = if self.fresh.is_some() && !self.draft { S::SpaceMapUpdating } else { S::SpaceMapScanning }.t();
            parts.push(part.map_or_else(|| word.to_owned(), |n| format!("{word} {n}%")));
        }
        if !self.scanning() && self.report.is_empty() && !self.report.partial {
            parts.push(S::SpaceMapEmpty.t().into());
        } else {
            parts.push(size(self.report.size(0), decimal));
            parts.push(crate::trn!(P::DetailsCountFiles, self.report.item(0).files));
        }
        if self.draft {
            parts.push(S::SpaceMapDraft.t().into());
        }
        if let Some((total, free)) = self.volume {
            parts.push(crate::tr!(S::SpaceMapFree, free = size(free, decimal), total = size(total, decimal)));
        }
        if self.hidden > 0 && self.state == State::Done {
            parts.push(crate::tr!(S::SpaceMapHidden, size = size(self.hidden, decimal)));
        }
        if self.state == State::Stopped {
            parts.push(S::SpaceMapStopped.t().into());
        }
        if !self.scanning() && self.report.partial {
            parts.push(S::SpaceMapPartial.t().into());
        }
        if self.report.folded {
            parts.push(S::SpaceMapFolded.t().into());
        }
        parts.join(" · ")
    }

    fn detail(&self, spot: Spot, decimal: bool) -> Option<(String, Vec<String>)> {
        let whole = self.report.size(self.view.root);
        let facts = |total: Totals, count: bool| {
            let mut out = vec![format!("{} · {}", size(self.report.measure(total), decimal), percent(self.report.measure(total), whole))];
            if total.bytes != total.disk {
                out.push(if self.report.logical { crate::tr!(S::SpaceMapOnDiskSize, size = size(total.disk, decimal)) } else { crate::tr!(S::SpaceMapLogicalSize, size = size(total.bytes, decimal)) });
            }
            if count {
                out.push(crate::trn!(P::DetailsCountFiles, total.files));
            }
            out
        };
        Some(match spot {
            Spot::Tile(id) | Spot::Row(id) | Spot::File(id) => {
                let end = self.view.tiles.iter().find(|t| t.id == id && t.rest.is_none()).map_or(id, |t| t.end);
                (self.full_path(end).display().into_owned(), facts(self.report.totals(id), self.report.is_dir(id)))
            }
            Spot::Rest(dir) => {
                let rest = self.view.tiles.iter().find(|t| t.id == dir && t.rest.is_some())?.rest?;
                (format!("{} · {}", S::SpaceMapOther.t(), self.full_path(dir).display()), facts(rest, true))
            }
            Spot::Kind(k) => {
                let sum = self.digest.kinds.iter().find(|sum| sum.kind == k)?;
                (self.report.kind_label(k), facts(sum.total, true))
            }
            _ => return None,
        })
    }

    fn spot_name(&self, spot: Spot, decimal: bool) -> String {
        match spot {
            Spot::Side(side) => self.side_label(side),
            Spot::Crumb(id) => self.crumb_label(id),
            Spot::Up => S::SpaceMapUp.t().into(),
            Spot::Metric => self.metric_label().into(),
            Spot::Scan => if self.scanning() { S::SpaceMapStop } else { S::SpaceMapRescan }.t().into(),
            Spot::Close => S::SpaceMapClose.t().into(),
            Spot::Open => S::MenuOpen.t().into(),
            Spot::Show => S::SpaceMapShow.t().into(),
            Spot::Delete => self.delete_label(decimal),
            Spot::Canvas | Spot::List | Spot::Thumb | Spot::Track => String::new(),
            _ => self.detail(spot, decimal).map_or_else(String::new, |(line, facts)| {
                let line = match spot {
                    Spot::Tile(id) | Spot::Row(id) | Spot::File(id) => self.report.label(id, id),
                    _ => line,
                };
                format!("{} · {line}", facts.join(" · "))
            }),
        }
    }

    fn side_label(&self, side: Side) -> String {
        match (side, self.view.only) {
            (Side::Tree, _) => S::SpaceMapTree.t().into(),
            (Side::Kinds, _) => S::SpaceMapTypes.t().into(),
            (Side::Files, Some(k)) if self.view.side == Side::Files => format!("{} {}", S::SpaceMapFiles.t(), self.report.kind_label(k)),
            (Side::Files, _) => S::SpaceMapFiles.t().into(),
        }
    }

    fn crumb_label(&self, id: u32) -> String {
        if id == 0 {
            return self.path.display().into_owned();
        }
        crate::name::display(self.report.name(id)).into_owned()
    }

    fn metric_label(&self) -> &'static str {
        if self.report.logical { S::SpaceMapLogical } else { S::SpaceMapOnDisk }.t()
    }

    fn delete_label(&self, decimal: bool) -> String {
        let picked = self.picked_total();
        if picked == Totals::default() {
            return S::ActionsItemDelete.t().into();
        }
        format!("{} · {}", S::ActionsItemDelete.t(), size(self.report.measure(picked), decimal))
    }
}

impl App {
    pub(super) fn on_map(&self) -> bool {
        self.tab().map_shown()
    }

    fn map(&self) -> Option<&Map> {
        self.tab().map.as_deref().filter(|_| self.on_map())
    }

    fn map_mut(&mut self) -> Option<&mut Map> {
        if !self.on_map() {
            return None;
        }
        self.tab_mut().map.as_deref_mut()
    }

    pub(super) fn mappable(&self, path: &FsPath) -> bool {
        matches!(path.kind(), PathKind::Drive | PathKind::Unix) && !crate::library::is_library(path) && crate::archive::split(path).is_none() && !path.is_network()
    }

    pub(super) fn map_target(&self) -> Option<FsPath> {
        let folders = self.selected_folders();
        let chosen = match folders.as_slice() {
            [Location::Local(one)] if self.selected_items().len() == 1 => Some(one.clone()),
            _ => None,
        };
        let here = match self.current_location() {
            Location::Local(p) => Some(p.clone()),
            _ => None,
        };
        chosen.or(here).filter(|p| self.mappable(p))
    }

    pub(super) fn space_map(&mut self, now: Instant) {
        if self.on_map() {
            return self.map_rescan();
        }
        match self.map_target() {
            Some(path) => self.open_map(path, now),
            None => self.status(S::SpaceMapLocal.t()),
        }
    }

    pub(super) fn open_map(&mut self, path: FsPath, now: Instant) {
        let volume = self.volume_of(&path);
        let id = self.gen();
        let map = Map::new(id, path.clone(), 0, volume);
        let ctl = map.ctl.clone();
        self.add_map_tab(Route { folder: Location::Local(path.clone()), select: None }, Box::new(map), now);
        self.effects.push(Effect::SpaceMap { id, path, ctl, draft: true });
    }

    fn volume_of(&self, path: &FsPath) -> Option<(u64, u64)> {
        self.nav.sidebar.places.drives.iter().find(|d| d.path.same(path) && d.total > 0).map(|d| (d.total, d.free))
    }

    pub(super) fn map_rescan(&mut self) {
        let id = self.gen();
        let Some(path) = self.map().map(|m| m.path.clone()) else { return };
        let volume = self.volume_of(&path);
        let Some(map) = self.map_mut() else { return };
        map.ctl.cancel();
        map.ctl = OpCtl::new(None);
        (map.id, map.state, map.volume) = (id, State::Scanning, volume);
        map.fresh = (!map.report.is_empty()).then(Report::new);
        if map.fresh.is_none() {
            let logical = map.report.logical;
            map.report = Report::new();
            map.report.logical = logical;
        }
        map.changed();
        let (ctl, draft) = (map.ctl.clone(), map.fresh.is_none());
        self.effects.push(Effect::SpaceMap { id, path, ctl, draft });
        self.map_layout();
    }

    pub(super) fn adopt_map(&mut self) {
        let id = self.gen();
        let Some(map) = self.tab_mut().map.as_deref_mut() else { return };
        if map.scanning() {
            return self.map_rescan();
        }
        map.id = id;
    }

    fn map_stop(&mut self) {
        let Some(map) = self.map_mut() else { return };
        map.ctl.cancel();
        map.state = State::Stopped;
        if map.draft {
            map.adopt();
        } else {
            map.fresh = None;
        }
        map.changed();
        self.map_layout();
    }

    pub(super) fn close_map(&mut self, now: Instant) {
        if self.on_map() {
            self.tab_mut().map = None;
            self.reload(self.tabs.cur, now);
            self.effects.push(Effect::Title(self.window_title()));
        }
    }

    fn map_layout(&mut self) {
        self.layout();
        self.dirty = true;
    }

    fn with_map(&mut self, id: u64, f: impl FnOnce(&mut Map)) {
        let owns = |t: &super::Tab| t.map.as_ref().is_some_and(|m| m.id == id);
        if let Some(panel) = self.tabs.panels.list.iter().find(|p| p.id != self.tabs.panels.here && p.tabs.iter().any(owns)).map(|p| p.id) {
            return self.visit(panel, |a| a.with_map(id, f));
        }
        let Some(k) = self.tabs.items.iter().position(owns) else { return };
        let Some(map) = self.tabs.items[k].map.as_deref_mut() else { return };
        f(map);
        if k == self.tabs.cur && map.stale && self.on_map() {
            self.map_layout();
        }
    }

    pub fn on_space_batch(&mut self, id: u64, batch: Batch, now: Instant) {
        self.with_map(id, |map| {
            if !map.scanning() {
                return;
            }
            map.collect(batch);
            let wait = LIVE_LAYOUT.max(map.pace * LAYOUT_SHARE);
            if map.laid.is_none_or(|at| now.saturating_duration_since(at) >= wait) {
                map.laid = Some(now);
                map.stale = true;
            }
        });
    }

    pub fn on_space_draft(&mut self, id: u64, batch: Batch) {
        self.with_map(id, |map| {
            if map.scanning() && map.fresh.is_none() && !map.draft {
                let mut draft = Report::new();
                draft.apply(batch);
                draft.logical = map.report.logical;
                if draft.item(0).bytes <= map.report.item(0).bytes {
                    return;
                }
                let live = std::mem::replace(&mut map.report, draft);
                map.follow(&live);
                (map.fresh, map.draft) = (Some(live), true);
                map.changed();
            }
        });
    }

    pub fn on_space_done(&mut self, id: u64, result: Result<(), String>) {
        self.with_map(id, |map| {
            if !map.scanning() {
                return;
            }
            map.state = match result {
                Ok(()) => State::Done,
                Err(e) => State::Failed(e),
            };
            if map.state == State::Done {
                map.adopt();
                map.hidden = map.volume.map_or(0, |(total, free)| total.saturating_sub(free).saturating_sub(map.report.item(0).disk));
            } else {
                map.fresh = None;
            }
            map.changed();
        });
    }

    pub fn on_space_gone(&mut self, id: u64, gone: &[u32]) {
        self.with_map(id, |map| map.drop_missing(gone));
    }

    pub(super) fn recheck_maps(&mut self, done: &OpReport) {
        self.each_pane(|a, k| {
            let Some(map) = a.tabs.items[k].map.as_deref() else { return };
            let paths: Vec<(u32, FsPath)> = done.items.iter().filter_map(|(from, _)| Some((map.report.find(&map.path, from).filter(|&id| id != 0)?, from.clone()))).collect();
            if !paths.is_empty() {
                a.effects.push(Effect::SpaceCheck { id: map.id, paths });
            }
        });
    }

    pub(super) fn layout_map(&mut self) {
        let l = &self.layout;
        let area = Rect::new(l.header.x, l.header.y, l.header.w, (l.bottom - l.header.y).max(0.0));
        let sc = self.scale;
        if let Some(map) = self.map_mut() {
            map.arrange(area, sc);
        }
    }

    pub(super) fn map_hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.map()?.hit(x, y).map(Hit::Map)
    }

    pub(super) fn map_pointer(&mut self, x: f32, y: f32) {
        if let Some(map) = self.map_mut() {
            map.view.pointer = (x, y);
        }
    }

    fn rehover_map(&mut self) {
        let Some((x, y)) = self.map().map(|m| m.view.pointer) else { return };
        if matches!(self.hover, Hit::Map(_)) {
            self.hover = self.map_hit(x, y).unwrap_or(Hit::None);
        }
    }

    pub(super) fn map_down(&mut self, spot: Spot, y: f32, button: MouseButton, clicks: u8, now: Instant) {
        self.focus = Focus::List;
        let m = self.mods;
        let Some(map) = self.map_mut() else { return };
        let item = match spot {
            Spot::Tile(id) | Spot::Row(id) | Spot::File(id) => id,
            _ => 0,
        };
        match button {
            MouseButton::Right => {
                if item != 0 && !map.view.marks.contains(&item) {
                    map.pick(item);
                    if matches!(spot, Spot::Tile(_)) && map.view.side == Side::Tree {
                        map.open_to(item);
                    }
                }
            }
            MouseButton::Middle => {
                if item != 0 && map.report.is_dir(item) {
                    self.map_open(item, now);
                }
            }
            _ => match spot {
                _ if item != 0 && clicks >= 2 && !m.ctrl && !m.shift => return self.map_enter(item, now),
                Spot::Tile(id) => map.click(id, m, true),
                Spot::Row(id) | Spot::File(id) => map.click(id, m, false),
                Spot::Rest(dir) => {
                    if clicks >= 2 {
                        if dir == map.view.root {
                            (map.view.fine, map.stale) = (true, true);
                        } else {
                            map.zoom(dir, 0);
                        }
                    } else {
                        let first = map.view.tiles.iter().find(|t| t.id == dir && t.rest.is_some()).map_or(0, |t| t.end);
                        if map.view.side != Side::Tree {
                            map.turn(Side::Tree);
                        }
                        map.view.opened = dir;
                        map.pick(first);
                    }
                }
                Spot::Kind(k) if clicks >= 2 => map.list_files(k),
                Spot::Kind(k) => map.highlight(k),
                Spot::Canvas | Spot::List => map.view.marks.clear(),
                Spot::Thumb => {
                    let grab = y - map.view.thumb.y;
                    self.drag = Drag::MapThumb { grab };
                }
                Spot::Track => {
                    let (page, thumb) = (map.view.rows, map.view.thumb);
                    map.view.offset = if y < thumb.y { map.view.offset.saturating_sub(page) } else { map.view.offset + page };
                    map.arrange_rows();
                }
                _ => self.pressed = Hit::Map(spot),
            },
        }
        self.map_layout();
    }

    pub(super) fn drag_map_thumb(&mut self, y: f32, grab: f32) {
        if let Some(map) = self.map_mut() {
            map.drag_thumb(y, grab);
            self.dirty = true;
        }
    }

    pub(super) fn map_click(&mut self, spot: Spot, now: Instant) {
        let Some(map) = self.map_mut().filter(|m| m.enabled(spot)) else { return };
        let focus = map.view.focus;
        match spot {
            Spot::Side(side) => map.turn(side),
            Spot::Crumb(id) => {
                let from = map.report.trail(map.view.root, id).first().copied().unwrap_or(0);
                map.zoom(id, from);
            }
            Spot::Up => {
                map.up();
            }
            Spot::Metric => return self.map_command(MapCmd::Metric, now),
            Spot::Scan if map.scanning() => return self.map_stop(),
            Spot::Scan => return self.map_rescan(),
            Spot::Close => return self.close_map(now),
            Spot::Open => return self.map_open(focus, now),
            Spot::Show => return self.map_show(focus, now),
            Spot::Delete => return self.map_delete(false),
            _ => return,
        }
        self.map_layout();
    }

    pub(super) fn map_invoke(&mut self, spot: Spot, open: bool, now: Instant) {
        match spot {
            Spot::Tile(id) | Spot::Row(id) | Spot::File(id) => {
                self.focus = Focus::List;
                if open {
                    return self.map_enter(id, now);
                }
                let Some(map) = self.map_mut() else { return };
                map.click(id, Mods::default(), matches!(spot, Spot::Tile(_)));
                self.map_layout();
            }
            Spot::Rest(_) | Spot::Kind(_) => self.map_down(spot, 0.0, MouseButton::Left, 1, now),
            _ => self.map_click(spot, now),
        }
    }

    fn map_enter(&mut self, id: u32, now: Instant) {
        let Some(map) = self.map_mut() else { return };
        if map.enter(id) {
            self.map_layout();
            self.rehover_map();
        } else if id != 0 && !map.report.is_dir(id) {
            self.map_show(id, now);
        }
    }

    fn map_show(&mut self, id: u32, now: Instant) {
        let Some(map) = self.map().filter(|_| id != 0) else { return };
        let route = Route { folder: Location::Local(map.full_path(map.report.item(id).parent)), select: Some(map.report.name(id).to_vec()) };
        self.dispatch(vec![route], OpenTarget::NewTab, now);
    }

    fn map_open(&mut self, id: u32, now: Instant) {
        let Some(map) = self.map().filter(|_| id != 0) else { return };
        let path = map.full_path(id);
        if map.report.is_dir(id) {
            self.dispatch(vec![Route { folder: Location::Local(path), select: None }], OpenTarget::NewTab, now);
        } else {
            let tab = self.tab().id;
            self.effects.push(Effect::Provider { provider: ProviderId::Local, req: ProviderRequest::Open { tab, path } });
        }
    }

    fn map_paths(&self) -> Vec<FsPath> {
        self.map().map_or_else(Vec::new, |map| outermost(map.picked().into_iter().map(|id| map.full_path(id)).collect()))
    }

    fn map_delete(&mut self, permanent: bool) {
        let paths = self.map_paths();
        if !paths.is_empty() {
            self.delete_or_ask(ProviderId::Local, if permanent { FileOp::Delete(paths) } else { FileOp::Trash(paths) });
        }
    }

    pub(super) fn map_command(&mut self, cmd: MapCmd, now: Instant) {
        match cmd {
            MapCmd::Show(id) => return self.map_show(id, now),
            MapCmd::Open(id) => return self.map_open(id, now),
            MapCmd::Rescan => return self.map_rescan(),
            MapCmd::Delete => return self.map_delete(false),
            MapCmd::Copy => return self.effects.push(Effect::SetClipboardFiles { paths: self.map_paths(), cut: false }),
            MapCmd::Zoom(_) | MapCmd::Up | MapCmd::Metric => {}
        }
        let Some(map) = self.map_mut() else { return };
        match cmd {
            MapCmd::Zoom(id) => {
                map.enter(id);
            }
            MapCmd::Up => {
                map.up();
            }
            _ => {
                map.report.measure_logical(!map.report.logical);
                map.changed();
            }
        }
        self.map_layout();
        self.rehover_map();
    }

    pub(super) fn map_menu(&mut self, x: f32, y: f32, spot: Spot) {
        let Some(map) = self.map() else { return };
        let item = match spot {
            Spot::Tile(id) | Spot::Row(id) | Spot::File(id) => id,
            _ => 0,
        };
        let (dir, path, several) = (item != 0 && map.report.is_dir(item), map.full_path(item), map.view.marks.len() > 1);
        let (zoomable, up, logical) = (dir && !map.report.children(item).is_empty(), map.enabled(Spot::Up), map.report.logical);
        let menu = self.collect(|_, m| {
            if item != 0 {
                if zoomable {
                    m.place(S::SpaceMapZoom.t(), PlaceCmd::Map(MapCmd::Zoom(item)), false);
                }
                m.place(if dir { S::MenuOpenInNewTab.t() } else { S::MenuOpen.t() }, PlaceCmd::Map(MapCmd::Open(item)), false);
                m.place(S::SpaceMapShow.t(), PlaceCmd::Map(MapCmd::Show(item)), false);
                m.separator();
                m.place(S::MenuCopy.t(), PlaceCmd::Map(MapCmd::Copy), false);
                if !several {
                    m.place(S::MenuCopyPath.t(), PlaceCmd::CopyPath(Location::Local(path.clone())), false);
                }
                m.place(S::MenuDelete.t(), PlaceCmd::Map(MapCmd::Delete), false);
                if !several {
                    m.separator();
                    m.place(S::MenuProperties.t(), if dir { PlaceCmd::Properties(path) } else { PlaceCmd::FileProperties(path) }, false);
                }
                return;
            }
            if up {
                m.place(S::SpaceMapUp.t(), PlaceCmd::Map(MapCmd::Up), false);
            }
            m.place(S::SpaceMapRescan.t(), PlaceCmd::Map(MapCmd::Rescan), false);
            m.place(S::SpaceMapOnDisk.t(), PlaceCmd::Map(MapCmd::Metric), !logical);
        });
        self.flit_menu(x, y, menu);
    }

    pub(super) fn map_wheel(&mut self, dy: f32, now: Instant) {
        let Hit::Map(spot) = self.hover else { return };
        let over_tiles = matches!(spot, Spot::Tile(_) | Spot::Rest(_) | Spot::Canvas);
        let steps = self.wheel_steps.add(super::pointer::Steps::Map(over_tiles), if over_tiles { dy } else { dy * LIST_WHEEL_ROWS }, now);
        let Some(map) = self.map_mut().filter(|_| steps != 0) else { return };
        if !over_tiles {
            map.view.offset = map.view.offset.saturating_add_signed(-steps as isize);
            map.arrange_rows();
            self.rehover_map();
            self.dirty = true;
            return;
        }
        let moved = match spot {
            _ if steps < 0 => map.up(),
            Spot::Tile(id) | Spot::Rest(id) => {
                let next = map.report.trail(id, map.view.root).first().copied().unwrap_or(0);
                map.enter(next)
            }
            _ => false,
        };
        if moved {
            self.map_layout();
            self.rehover_map();
        }
    }

    pub(super) fn map_key(&mut self, key: Key, m: Mods, now: Instant) -> bool {
        let Some(map) = self.map_mut() else { return false };
        let focus = map.view.focus;
        if is_menu_key(key, m) {
            let v = &map.view;
            let spot = if focus == 0 { Spot::Canvas } else { Spot::Row(focus) };
            let r = v.shown.iter().find(|(_, s, _)| matches!(s, Spot::Row(id) | Spot::File(id) if *id == focus)).map_or(v.canvas, |(r, ..)| *r);
            self.map_menu(r.x + r.h, r.y + r.h.min(r.w) / 2.0, spot);
            return true;
        }
        match key {
            Key::Enter if m.alt && focus != 0 => {
                let path = map.full_path(focus);
                let cmd = if map.report.is_dir(focus) { PlaceCmd::Properties(path) } else { PlaceCmd::FileProperties(path) };
                self.place_command(cmd, now);
                return true;
            }
            _ if m.alt => return false,
            Key::Left | Key::Right if m.ctrl => {
                let side = map.view.side.beside(if key == Key::Right { 1 } else { -1 });
                map.turn(side);
            }
            Key::Left | Key::Right => map.sideways(key == Key::Right),
            Key::Up | Key::Down | Key::PageUp | Key::PageDown | Key::Home | Key::End => map.step(key, m),
            Key::Space if focus != 0 && map.view.side != Side::Kinds => map.click(focus, Mods { ctrl: true, ..Mods::default() }, false),
            Key::Enter if !m.ctrl && !m.shift => match (map.view.side, map.view.only) {
                (Side::Kinds, Some(k)) => map.list_files(k),
                _ => {
                    self.map_enter(focus, now);
                    return true;
                }
            },
            Key::Backspace if !m.ctrl => {
                map.up();
            }
            Key::Escape if map.view.only.is_some() => {
                map.view.only = None;
                map.changed();
            }
            Key::Escape if !map.view.marks.is_empty() => map.pick(0),
            Key::Delete if !m.ctrl => {
                self.map_delete(m.shift);
                return true;
            }
            Key::Char('C') if m.ctrl && !m.shift => {
                if !map.view.marks.is_empty() {
                    self.map_command(MapCmd::Copy, now);
                }
                return true;
            }
            _ => return false,
        }
        self.map_layout();
        true
    }

    pub(super) fn map_tip_anchor(&self, spot: Spot) -> Option<Rect> {
        self.map()?.rect(spot)
    }

    pub(super) fn map_tip(&self, spot: Spot) -> Option<TipText> {
        let map = self.map()?;
        let decimal = self.style.decimal;
        let plain = |line: S| Some(TipText { line: line.t().into(), command: None, keys: Vec::new(), details: Vec::new() });
        match spot {
            Spot::Up => plain(S::SpaceMapUp),
            Spot::Metric => plain(S::SpaceMapMetricTip),
            Spot::Scan => plain(if map.scanning() { S::SpaceMapStop } else { S::SpaceMapRescan }),
            Spot::Close => plain(S::SpaceMapClose),
            Spot::Tile(id) | Spot::Row(id) | Spot::File(id) => {
                let (path, mut details) = map.detail(spot, decimal)?;
                let end = map.view.tiles.iter().find(|t| t.id == id && t.rest.is_none()).map_or(id, |t| t.end);
                details.push(path);
                Some(TipText { line: map.report.label(id, end), command: None, keys: Vec::new(), details })
            }
            _ => map.detail(spot, decimal).map(|(line, details)| TipText { line, command: None, keys: Vec::new(), details }),
        }
    }

    pub(super) fn map_accessibility(&self, t: &mut A11yTree, targets: &mut Vec<(u64, Hit)>) -> usize {
        const MAP: u64 = 28;
        let Some(map) = self.map() else { return 0 };
        let (v, decimal) = (&map.view, self.style.decimal);
        let page = t.add(0, MAP, Role::List, self.tab().title(), v.area);
        t.nodes[page].help = map.note(decimal);
        t.nodes[page].multiple = true;
        let mut focus = page;
        for &(r, spot) in &v.controls {
            let node = super::a11y::put(t, targets, page, Hit::Map(spot), Role::Button, &map.spot_name(spot, decimal), r);
            t.nodes[node].enabled = map.enabled(spot);
            t.nodes[node].selected = matches!(spot, Spot::Side(side) if side == v.side);
        }
        for &(r, spot, _) in &v.shown {
            let node = super::a11y::put(t, targets, page, Hit::Map(spot), Role::ListItem, &map.spot_name(spot, decimal), r);
            let (selected, current) = match spot {
                Spot::Row(id) | Spot::File(id) => (v.marks.contains(&id), v.focus == id),
                Spot::Kind(k) => (v.only == Some(k), v.only == Some(k)),
                _ => (false, false),
            };
            t.nodes[node].selected = selected;
            if current {
                focus = node;
            }
        }
        for tile in &v.tiles {
            let spot = if tile.rest.is_some() { Spot::Rest(tile.id) } else { Spot::Tile(tile.id) };
            let node = super::a11y::put(t, targets, page, Hit::Map(spot), Role::Button, &map.spot_name(spot, decimal), tile.r);
            t.nodes[node].selected = tile.rest.is_none() && v.marks.contains(&tile.id);
        }
        focus
    }
}

#[cfg(test)]
#[path = "../../test/ui/space_map.rs"]
mod tests;
