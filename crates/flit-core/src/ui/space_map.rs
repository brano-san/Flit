mod report;
mod paint;
mod layout;

pub use report::{Item, Report, Summary};

use super::archive::Kind;
use super::form::Form;
use super::{App, Effect, Hit, Route};
use crate::a11y::{Role, Tree};
use crate::i18n::{P, S};
use crate::input::Key;
use crate::location::{Location, ProviderId};
use crate::open::OpenTarget;
use crate::path::{FsPath, PathKind};
use crate::provider::{FileOp, OpCtl};
use crate::render::Rect;

pub(super) const TREE: usize = 5;
const TYPES: usize = 6;

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Tile(u32),
    Row(u32, usize),
    Kind(u16),
    Switch(bool),
    Other(u64),
}

#[derive(Default)]
struct View {
    root: u32,
    selected: u32,
    opened: u32,
    types: bool,
    highlight: Option<u16>,
    cursor: usize,
    offset: usize,
    rows: usize,
    reveal: bool,
    rects: Vec<(Rect, Target)>,
    area: Rect,
    bar: Option<Rect>,
}

pub(super) struct Map {
    id: u64,
    ctl: OpCtl,
    path: FsPath,
    title: String,
    report: Report,
    view: View,
    ready: bool,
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

impl Report {
    fn item(&self, i: u32) -> &Item {
        &self.items[i as usize]
    }
    fn label(&self, i: u32) -> String {
        let mut s = crate::name::display(self.name(i)).into_owned();
        if self.item(i).kind == 0 {
            s.push('/');
        }
        s
    }
    fn extension(&self, k: u16) -> String {
        match k {
            1 => S::SpaceMapNone.t().into(),
            2 => S::SpaceMapOther.t().into(),
            _ => format!(".{}", self.kinds[k as usize].ext),
        }
    }
    fn share(&self, k: u16) -> String {
        let mut out = String::new();
        crate::i18n::decimal(&mut out, self.kinds[k as usize].bytes as f64 * 100.0 / self.item(0).bytes.max(1) as f64, 1);
        out + "%"
    }
    fn detail(&self, target: Target, decimal: bool) -> String {
        match target {
            Target::Switch(types) => if types { S::SpaceMapTypes } else { S::SpaceMapTree }.t().into(),
            Target::Other(bytes) => format!("{} · {}", size(bytes, decimal), S::SpaceMapOther.t()),
            Target::Tile(i) | Target::Row(i, _) => format!("{} · {}", size(self.item(i).bytes, decimal), self.label(i)),
            Target::Kind(k) => {
                let sum = &self.kinds[k as usize];
                format!("{} · {} · {} · {}", self.extension(k), size(sum.bytes, decimal), crate::trn!(P::DetailsCountFiles, sum.files), self.share(k))
            }
        }
    }
}

impl Map {
    fn selected(&self) -> Option<u32> {
        (self.view.selected != self.view.root).then_some(self.view.selected)
    }

    pub(super) fn slot(&self) -> usize {
        if self.view.types {
            TYPES
        } else {
            TREE
        }
    }

    pub(super) fn enabled(&self, b: usize) -> bool {
        match b {
            0 | 3 => self.selected().is_some() && !self.view.types,
            1 => self.view.root != 0,
            2 => !self.view.types && self.selected().is_some_and(|i| self.report.item(i).kind == 0),
            TREE | TYPES => self.selected().is_some(),
            _ => true,
        }
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.view.rects.iter().rposition(|(r, _)| r.contains(x, y)).map(|i| Hit::FormTile(0, i))
    }

    fn zoom(&mut self, root: u32, select: Option<u32>) {
        let selected = select.or_else(|| self.report.children(root).first().copied()).unwrap_or(root);
        let opened = if select.is_none() && !self.report.children(selected).is_empty() { selected } else { root };
        self.title = format!("{} · {}", S::SpaceMapTitle.t(), self.report.path(&self.path, root).display());
        self.view = View { selected, root, opened, reveal: true, ..View::default() };
    }

    fn switch(&mut self, types: bool) {
        let v = &mut self.view;
        v.types = types;
        v.offset = 0;
        v.reveal = true;
        if !types {
            v.highlight = None;
        }
    }

    pub(super) fn select(&mut self, i: usize) -> bool {
        let Some(&(_, target)) = self.view.rects.get(i) else { return false };
        match target {
            Target::Tile(id) | Target::Row(id, _) => {
                self.view.types = false;
                self.view.highlight = None;
                self.view.reveal = true;
                self.view.selected = id;
                if matches!(target, Target::Tile(_)) {
                    self.view.opened = if self.report.children(id).is_empty() { self.report.item(id).parent } else { id };
                } else if !self.report.children(id).is_empty() {
                    self.view.opened = if self.view.opened == id { self.report.item(id).parent } else { id };
                }
                return true;
            }
            Target::Switch(types) => self.switch(types),
            Target::Kind(k) => {
                self.view.cursor = self.report.ranking.iter().position(|&n| n == k).unwrap_or_default();
                self.view.highlight = (self.view.highlight != Some(k)).then_some(k);
            }
            Target::Other(_) => {}
        }
        false
    }

    pub(super) fn scroll(&mut self, delta: f32) {
        self.view.offset = self.view.offset.saturating_add_signed((-3.0 * delta).round() as isize);
        self.view.reveal = false;
    }

    fn active(&self, t: Target) -> bool {
        match t {
            Target::Tile(i) | Target::Row(i, _) => !self.view.types && self.selected() == Some(i),
            Target::Kind(k) => self.view.highlight == Some(k),
            Target::Switch(types) => types == self.view.types,
            _ => false,
        }
    }

    pub(super) fn a11y(&self, t: &mut Tree, targets: &mut Vec<(u64, Hit)>, d: usize, decimal: bool) -> Option<usize> {
        let mut focus = None;
        for (i, &(r, target)) in self.view.rects.iter().enumerate() {
            let role = match target {
                Target::Row(..) | Target::Kind(_) => Role::ListItem,
                Target::Other(_) => Role::Text,
                _ => Role::Button,
            };
            let node = super::a11y::put(t, targets, d, Hit::FormTile(0, i), role, &self.report.detail(target, decimal), r);
            t.nodes[node].selected = self.active(target);
            if (t.nodes[node].selected && matches!(target, Target::Row(..) | Target::Tile(_))) || matches!(target,Target::Kind(k) if self.report.ranking.get(self.view.cursor)==Some(&k)) {
                focus = Some(node);
            }
        }
        focus
    }

    fn navigate(&mut self, key: Key) {
        let tree = self.report.tree(&self.view);
        let v = &mut self.view;
        let (n, cursor) = if v.types { (self.report.ranking.len(), v.cursor) } else { (tree.len, tree.cursor) };
        if n == 0 {
            return;
        }
        let next = match key {
            Key::Home => 0,
            Key::End => n - 1,
            Key::PageUp => cursor.saturating_sub(v.rows),
            Key::PageDown => (cursor + v.rows).min(n - 1),
            Key::Up => cursor.saturating_sub(1),
            Key::Right if !v.types => {
                if let Some(&first) = self.report.children(v.selected).first() {
                    v.opened = v.selected;
                    v.selected = first;
                    v.reveal = true;
                } else {
                    self.switch(true);
                }
                return;
            }
            Key::Left => {
                if v.types {
                    self.switch(false);
                    return;
                }
                if v.selected == v.opened {
                    v.opened = self.report.item(v.selected).parent;
                    return;
                }
                let parent = self.report.item(v.selected).parent;
                if parent != v.root {
                    v.selected = parent;
                    v.opened = self.report.item(parent).parent;
                    v.reveal = true;
                }
                return;
            }
            _ => (cursor + 1).min(n - 1),
        };
        v.reveal = true;
        if v.types {
            v.cursor = next;
            v.highlight = Some(self.report.ranking[next]);
        } else if let Some((id, _)) = tree.at(next) {
            v.selected = id;
        }
    }
}

impl App {
    pub(super) fn map_path(&self) -> Option<FsPath> {
        let Location::Local(p) = self.current_location() else { return None };
        (matches!(p.kind(), PathKind::Drive | PathKind::Unix) && self.archive_view().is_none() && !crate::library::is_library(p)).then(|| p.clone())
    }

    pub(super) fn space_map(&mut self) {
        let Some(path) = self.map_path() else { return self.status(S::SpaceMapLocal.t()) };
        let id = self.gen();
        let ctl = OpCtl::new(None);
        self.effects.push(Effect::SpaceMap { id, path: path.clone(), ctl: ctl.clone() });
        let title = format!("{} · {}", S::SpaceMapTitle.t(), path.display());
        let map = Map { id, ctl, path, title, report: Report::default(), view: View::default(), ready: false };
        let mut f = Form::new(Kind::SpaceMap(Box::new(map)), S::SpaceMapTitle.t(), Vec::new(), vec![S::SpaceMapShow.t(), S::ActionsNavUp.t(), S::UiButtonOpenFolder.t(), S::ActionsItemDelete.t(), S::ArchiveClose.t()]);
        f.say(S::UiStatusLoading.t(), false);
        f.focus = TREE;
        self.open_form(f);
    }

    pub fn on_space_progress(&mut self, id: u64, count: u64, bytes: u64) {
        let Some(f) = &mut self.dialogs.form else { return };
        if matches!(&f.kind,Kind::SpaceMap(m) if m.id==id && !m.ready) {
            f.say(format!("{} · {} · {}", S::UiStatusLoading.t(), crate::trn!(P::DetailsCountFiles, count), size(bytes, self.style.decimal)), false);
            self.dirty = true;
        }
    }

    pub fn on_space_map(&mut self, id: u64, report: Result<Report, String>) {
        let Some(f) = &mut self.dialogs.form else { return };
        let Kind::SpaceMap(map) = &mut f.kind else { return };
        if map.id != id || map.ready {
            return;
        }
        map.ready = true;
        match report {
            Err(e) => f.say(e, true),
            Ok(result) => {
                map.report = result;
                map.zoom(0, None);
                let mut note = if map.report.children(0).is_empty() && !map.report.partial {
                    S::SpaceMapEmpty.t().to_owned()
                } else {
                    let n = map.report.kinds.iter().map(|k| k.files).sum::<u64>();
                    format!("{} · {}", size(map.report.items.first().map_or(0, |n| n.bytes), self.style.decimal), crate::trn!(P::DetailsCountFiles, n))
                };
                if map.report.folded {
                    note.push_str(" · ");
                    note.push_str(S::SpaceMapFolded.t());
                }
                let partial = map.report.partial;
                if partial {
                    note.push_str(" · ");
                    note.push_str(S::SpaceMapPartial.t());
                }
                f.say(note, partial);
            }
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn map_key(&mut self, key: Key, shift: bool) -> bool {
        let Some(f) = &mut self.dialogs.form else { return false };
        let Kind::SpaceMap(map) = &mut f.kind else { return false };
        match key {
            Key::Backspace => self.form_button(1),
            Key::Delete if !shift && map.enabled(3) => self.form_button(3),
            Key::Tab => {
                if f.focus == TYPES {
                    map.switch(false);
                }
                loop {
                    f.focus = (f.focus + if shift { TYPES } else { 1 }) % (TYPES + 1);
                    if map.enabled(f.focus) {
                        break;
                    }
                }
                if f.focus >= TREE {
                    map.switch(f.focus == TYPES);
                }
            }
            Key::Home | Key::End | Key::Left | Key::Up | Key::Right | Key::Down | Key::PageUp | Key::PageDown if map.selected().is_some() => {
                map.navigate(key);
                f.focus = map.slot();
            }
            Key::Enter | Key::Space if f.focus == TYPES => {
                let k = map.report.ranking.get(map.view.cursor).copied();
                map.view.highlight = if map.view.highlight == k { None } else { k };
            }
            Key::Enter | Key::Space if f.focus == TREE => self.form_submit(TREE),
            _ => return false,
        }
        self.layout();
        self.dirty = true;
        true
    }

    pub(super) fn submit_map(&mut self, mut f: Form, b: usize) -> Option<Form> {
        let Kind::SpaceMap(map) = &mut f.kind else { return None };
        if !map.enabled(b) {
            return Some(f);
        }
        if b == 1 {
            let id = map.view.root;
            map.zoom(map.report.item(id).parent, Some(id));
            f.focus = TREE;
            return Some(f);
        }
        let id = map.selected()?;
        let n = map.report.item(id);
        if b == TREE && n.kind == 0 {
            map.zoom(id, None);
            f.focus = TREE;
            return Some(f);
        }
        if b == 3 {
            self.delete_or_ask(ProviderId::Local, FileOp::Trash(vec![map.report.path(&map.path, id)]));
        } else {
            let (folder, select) = if b == 2 { (id, None) } else { (n.parent, Some(map.report.name(id).to_vec())) };
            let route = Route { folder: Location::from_local(map.report.path(&map.path, folder)), select };
            self.dispatch(vec![route], OpenTarget::CurrentTab, self.clock());
        }
        None
    }
}
