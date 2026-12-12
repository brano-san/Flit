use super::archive::Kind;
use super::form::Form;
use super::{App, Effect, Hit, Route};
use crate::a11y::{Role, Tree};
use crate::i18n::S;
use crate::input::Key;
use crate::location::Location;
use crate::open::OpenTarget;
use crate::path::{FsPath, PathKind};
use crate::provider::OpCtl;
use crate::render::Rect;
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::theme::Theme;

#[derive(Debug)]
pub struct Item {
    pub name: Vec<u8>,
    pub directory: bool,
    pub bytes: u64,
}

#[derive(Default, Debug)]
pub struct Report {
    pub items: Vec<Item>,
    pub partial: bool,
}

pub(super) struct Map {
    id: u64,
    ctl: OpCtl,
    path: FsPath,
    items: Vec<Item>,
    rects: Vec<Rect>,
    selected: usize,
    area: Rect,
}

impl Drop for Map {
    fn drop(&mut self) {
        self.ctl.cancel();
    }
}

fn total(items: &[Item]) -> u64 {
    items.iter().fold(0u64, |sum, i| sum.saturating_add(i.bytes))
}

fn partition(items: &[Item], r: Rect, rects: &mut Vec<Rect>) {
    if items.len() <= 1 {
        if !items.is_empty() {
            rects.push(r)
        }
        return;
    }
    let bytes = total(items);
    let mut left = items[0].bytes;
    let mut mid = 1;
    while mid + 1 < items.len() && left < bytes / 2 && left.abs_diff(bytes / 2) > left.saturating_add(items[mid].bytes).abs_diff(bytes / 2) {
        left = left.saturating_add(items[mid].bytes);
        mid += 1;
    }
    let ratio = left as f32 / bytes.max(1) as f32;
    let (a, b) = if r.w >= r.h {
        let w = (r.w * ratio).round().min(r.w);
        (Rect { w, ..r }, Rect { x: r.x + w, w: r.w - w, ..r })
    } else {
        let h = (r.h * ratio).round().min(r.h);
        (Rect { h, ..r }, Rect { y: r.y + h, h: r.h - h, ..r })
    };
    partition(&items[..mid], a, rects);
    partition(&items[mid..], b, rects);
}

impl Item {
    fn label(&self) -> String {
        if self.name.is_empty() {
            return S::SpaceMapOther.t().to_owned();
        }
        let mut s = crate::name::display(&self.name).into_owned();
        if self.directory {
            s.push('/');
        }
        s
    }

    fn detail(&self, decimal: bool) -> String {
        let mut text = String::new();
        crate::fmt::size_in(&mut text, self.bytes, decimal);
        format!("{text} · {}", self.label())
    }
}

impl Map {
    pub(super) fn enabled(&self, button: usize) -> bool {
        match button {
            0 => self.items.get(self.selected).is_some_and(|item| !item.name.is_empty()),
            1 => !self.path.is_root(),
            3 => !self.items.is_empty(),
            _ => true,
        }
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.rects.iter().position(|r| r.contains(x, y)).map(|i| Hit::FormTile(0, i))
    }

    pub(super) fn select(&mut self, i: usize) -> bool {
        if i >= self.items.len() {
            return false;
        }
        self.selected = i;
        true
    }

    pub(super) fn a11y(&self, t: &mut Tree, targets: &mut Vec<(u64, Hit)>, d: usize, decimal: bool) -> Option<usize> {
        let mut focus = None;
        for (i, (item, &r)) in self.items.iter().zip(&self.rects).enumerate() {
            let node = super::a11y::put(t, targets, d, Hit::FormTile(0, i), Role::Button, &item.detail(decimal), r);
            if i == self.selected {
                t.nodes[node].selected = true;
                focus = Some(node);
            }
        }
        focus
    }
}

impl Form {
    pub(super) fn layout_map(&mut self, w: f32, h: f32, sc: f32) -> bool {
        let Kind::SpaceMap(map) = &mut self.kind else { return false };
        let s = |v: f32| (v * sc).round();
        let width = (w - s(32.0)).min(s(1080.0)).max(1.0);
        let height = (h - s(70.0)).min(s(760.0)).max(1.0);
        let x = ((w - width) / 2.0).round();
        let y = ((h - height) / 2.0).round();
        self.rect = Rect::new(x, y, width, height);
        map.area = Rect::new(x + s(12.0), y + s(66.0), (width - s(24.0)).max(1.0), (height - s(146.0)).max(1.0));
        map.rects.clear();
        partition(&map.items, map.area, &mut map.rects);
        let bw = ((width - s(40.0)) / 3.0).floor().min(s(144.0));
        self.button_rects = (0..3).map(|i| Rect::new(self.rect.right() - s(12.0) - bw - (2 - i) as f32 * (bw + s(6.0)), self.rect.bottom() - s(42.0), bw, s(30.0))).collect();
        true
    }
}

impl App {
    pub(super) fn map_path(&self) -> Option<FsPath> {
        let Location::Local(p) = self.current_location() else { return None };
        (matches!(p.kind(), PathKind::Drive | PathKind::Unix) && self.archive_view().is_none() && !crate::library::is_library(p)).then(|| p.clone())
    }

    pub(super) fn space_map(&mut self) {
        if let Some(path) = self.map_path() {
            self.scan_space(path)
        } else {
            self.status(S::SpaceMapLocal.t())
        }
    }

    fn scan_space(&mut self, path: FsPath) {
        let id = self.gen();
        let ctl = OpCtl::new(None);
        self.effects.push(Effect::SpaceMap { id, path: path.clone(), ctl: ctl.clone() });
        let map = Map { id, ctl, path, items: Vec::new(), rects: Vec::new(), selected: 0, area: Rect::default() };
        let mut f = Form::new(Kind::SpaceMap(Box::new(map)), S::SpaceMapTitle.t(), Vec::new(), vec![S::SpaceMapShow.t(), S::ActionsNavUp.t(), S::ArchiveClose.t()]);
        f.say(S::UiStatusLoading.t(), false);
        f.focus = 3;
        self.open_form(f);
    }

    pub fn on_space_map(&mut self, id: u64, report: Result<Report, String>) {
        let Some(f) = &mut self.dialogs.form else { return };
        let Kind::SpaceMap(map) = &mut f.kind else { return };
        if map.id != id {
            return;
        }
        match report {
            Err(e) => f.say(e, true),
            Ok(result) => {
                map.items = result.items;
                let mut text = String::new();
                crate::fmt::size_in(&mut text, total(&map.items), self.style.decimal);
                if result.partial {
                    text.push_str(" · ");
                    text.push_str(S::SpaceMapPartial.t());
                }
                f.say(text, result.partial);
            }
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn map_key(&mut self, key: Key, shift: bool) -> bool {
        let Some(f) = &mut self.dialogs.form else { return false };
        let Kind::SpaceMap(map) = &mut f.kind else { return false };
        let n = map.items.len();
        match key {
            Key::Backspace => self.form_button(1),
            Key::Tab => loop {
                f.focus = (f.focus + if shift { 3 } else { 1 }) % 4;
                if map.enabled(f.focus) {
                    break;
                }
            },
            Key::Home | Key::End | Key::Left | Key::Up | Key::Right | Key::Down if n > 0 => {
                f.focus = 3;
                map.selected = match key {
                    Key::Home => 0,
                    Key::End => n - 1,
                    Key::Left | Key::Up => (map.selected + n - 1) % n,
                    _ => (map.selected + 1) % n,
                };
            }
            Key::Enter | Key::Space if f.focus == 3 => self.form_submit(3),
            _ => return false,
        }
        self.dirty = true;
        true
    }

    pub(super) fn submit_map(&mut self, f: Form, b: usize) -> Option<Form> {
        let Kind::SpaceMap(map) = &f.kind else { return None };
        if b == 1 {
            let Some(parent) = map.path.parent() else { return Some(f) };
            self.scan_space(parent);
        } else {
            let Some(item) = map.items.get(map.selected).filter(|i| !i.name.is_empty()) else { return Some(f) };
            if b == 3 && item.directory {
                self.scan_space(map.path.join(&item.name));
            } else {
                let route = Route { folder: Location::from_local(map.path.clone()), select: Some(item.name.clone()) };
                self.dispatch(vec![route], OpenTarget::CurrentTab, self.clock());
            }
        }
        None
    }

    pub(super) fn draw_map<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, sc: f32) -> bool {
        let Some(f) = &self.dialogs.form else { return false };
        let Kind::SpaceMap(map) = &f.kind else { return false };
        let s = |v: f32| (v * sc).round();
        let p = f.rect;
        let area = map.area;
        let font = FontStyle::new(FontFamily::Ui, 13.0 * sc, false);
        let bold = FontStyle::new(FontFamily::Ui, 15.0 * sc, true);
        super::widgets::Paint::new(g, t, sc).frame(p);
        g.text(area.x, p.y + s(24.0), &format!("{} · {}", f.title, map.path.display()), bold, t.text, area.w);
        g.text(area.x, p.y + s(48.0), &f.note, font, if f.error { t.error } else { t.text_dim }, area.w);
        g.dl.rect(area, t.input_bg);
        let mut at = map.selected;
        for (i, (item, &r)) in map.items.iter().zip(&map.rects).enumerate() {
            if r.w < 2.0 || r.h < 2.0 {
                continue;
            }
            let hot = self.hover == Hit::FormTile(0, i);
            if hot {
                at = i;
            }
            let tint = if item.directory { t.accent } else { t.teal };
            let tile = r.inset(1.0, 1.0);
            g.dl.round_rect(tile, tint.alpha(if hot { 0x80 } else { 0x38 }), s(3.0));
            if r.w > s(46.0) && r.h > s(22.0) {
                let label = if r.w > s(150.0) { item.detail(self.style.decimal) } else { item.label() };
                g.text(r.x + s(6.0), r.y + s(16.0), &label, font, t.text, r.w - s(12.0));
            }
            if map.selected == i && f.focus == 3 {
                g.dl.outline(tile, t.focus_ring, s(3.0), s(2.0));
            }
        }
        if let Some(item) = map.items.get(at) {
            g.text(area.x, area.bottom() + s(24.0), &item.detail(self.style.decimal), font, t.text, area.w);
        }
        for (i, (&r, label)) in f.button_rects.iter().zip(&f.buttons).enumerate() {
            let mut paint = super::widgets::Paint::new(g, t, sc);
            if map.enabled(i) {
                paint.button(r, label, font, (f.focus == i || self.hover == Hit::Form(i)).then_some(t.accent));
            } else {
                paint.centered(r, label, font, t.text_dim);
            }
        }
        true
    }
}
