use super::entry::key_under;
use super::layouts::Parts;
use super::palette::{Palette, Pick};
use super::{App, Effect, Route, MAX_OPEN};
use crate::listing::{attr, Entry};
use crate::i18n::{P, S};
use crate::location::{Location, ProviderId};
use crate::open::OpenTarget;
use crate::path::{FsPath, PathKind};
use crate::provider::{FileOp, OpReport, ProviderRequest};
use crate::render::{Color, Rect};
use crate::sort::{self, GroupField};
use crate::tags::{self, Tag, TagEvent, TagRequest, Tags, COLORS, MAX_TAGS};
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::view::{DirView, Group};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const G_TAG: &str = "\u{E8EC}";
#[cfg(windows)]
const G_CLOUD: &str = "\u{E753}";
#[cfg(windows)]
const G_ON_DEVICE: &str = "\u{EC61}";
const FIX_WINDOW: Duration = Duration::from_secs(10);
const MAX_MARKS: usize = 6;
const MARK: f32 = 8.0;
const MARK_GAP: f32 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum TagPick {
    Manage,
    Actions(usize),
    Name { tag: Option<usize>, assign: Vec<FsPath> },
    Color { tag: Option<usize>, name: String, assign: Vec<FsPath> },
    Delete(usize),
    OpenAll,
}

impl TagPick {
    pub(super) fn placeholder(&self) -> &'static str {
        match self {
            TagPick::Manage => S::SidebarTagFilter.t(),
            TagPick::Actions(_) => S::SidebarTagChooseAction.t(),
            TagPick::Name { tag: None, .. } => S::SidebarTagNewName.t(),
            TagPick::Name { .. } => S::SidebarTagRenameTo.t(),
            TagPick::Color { .. } => S::SidebarTagFilterColors.t(),
            TagPick::Delete(_) => S::SidebarTagDeletePrompt.t(),
            TagPick::OpenAll => S::SidebarTagOpenWhich.t(),
        }
    }

    pub(super) fn empty(&self) -> &'static str {
        match self {
            TagPick::Name { tag: None, .. } => S::SidebarTagEnterCreates.t(),
            TagPick::Name { .. } => S::SidebarTagEnterRenames.t(),
            TagPick::Color { .. } => S::SidebarTagNoColors.t(),
            _ => S::SidebarTagNoMatch.t(),
        }
    }

    pub(super) fn is_input(&self) -> bool {
        matches!(self, TagPick::Name { .. })
    }
}

fn items_text(n: usize) -> String {
    crate::trn!(P::DetailsCountItems, n)
}

impl App {
    pub fn tags(&self) -> &Arc<Tags> {
        &self.nav.sidebar.tags
    }

    pub fn tags_enabled(&self) -> bool {
        !self.nav.sidebar.tags_disabled
    }

    pub(super) fn set_tags_enabled(&mut self, on: bool) {
        if on == self.tags_enabled() {
            return;
        }
        self.nav.sidebar.tags_disabled = !on;
        self.nav.sidebar.rebuild();
        self.quick_tags = false;
        if self.own_menu_open() {
            self.close_own_menu();
        }
        if self.nav.palette.as_ref().is_some_and(|p| matches!(p.pick, Pick::Tags(_) | Pick::Commands | Pick::SavedFilters)) {
            self.close_palette();
        }
        self.each_pane(|app, k| {
            let before = app.tabs.items[k].view_spec;
            app.sync_spec(k);
            if before != app.tabs.items[k].view_spec {
                app.resort(k);
            }
            if app.tabs.items[k].filter.as_ref().is_some_and(|f| tags::has_tag_term(f.text())) {
                app.refilter_tab(k);
            }
        });
        self.refresh_tag_search();
        self.refresh_portable_tags();
    }

    pub fn tag_defs(&self) -> &[Tag] {
        if self.tags_enabled() {
            &self.tags().defs
        } else {
            &[]
        }
    }

    pub fn on_tags(&mut self, ev: TagEvent, now: Instant) {
        match ev {
            TagEvent::Changed { tags, files, dropped } => {
                let defs_changed = self.tags_enabled() && self.tag_defs() != tags.defs.as_slice();
                if let Some(k) = dropped {
                    self.drop_tag_bit(k);
                }
                self.set_tags(tags);
                if defs_changed {
                    let clock = crate::query_attrs::Clock::system(self.utc_offset_min);
                    let tags = self.tags().clone();
                    for tab in self.tabs.all_mut() {
                        if tab.filter.as_ref().is_some_and(|f| crate::tags::has_tag_term(f.text())) {
                            tab.refilter_view(clock, &tags.defs);
                        }
                    }
                }
                self.tag_fixes.extend(files.into_iter().map(|(path, mask)| (path, mask, now + FIX_WINDOW)));
                self.apply_tag_fixes(now);
            }
            TagEvent::Status(message) => self.status(message),
            TagEvent::Error(message) => self.status_error(message),
        }
    }

    pub fn selection_tags(&self) -> (u32, u32) {
        let Some(v) = &self.tab().view else { return (0, 0) };
        let mut masks = v.selected().map(|i| v.listing().entries[i as usize].tags).peekable();
        if masks.peek().is_none() {
            return (0, 0);
        }
        masks.fold((0, u32::MAX), |(any, all), m| (any | m, all & m))
    }

    pub fn toggle_tag(&mut self, k: usize) {
        let Some(items) = self.tag_items() else { return };
        let on = self.selection_tags().1 & (1 << k) == 0;
        self.effects.push(Effect::Tags(TagRequest::Set { items, tag: k, on }));
    }

    pub(super) fn toggle_quick_tags(&mut self) {
        if self.quick_tags {
            self.quick_tags = false;
        } else if self.tag_defs().is_empty() {
            self.status(S::SidebarTagNoneYet.t());
        } else if self.tag_items().is_some() {
            self.quick_tags = true;
            self.tab_mut().status = None;
            self.focus = super::Focus::List;
        }
        self.dirty = true;
    }

    pub(super) fn quick_tag_key(&mut self, key: crate::input::Key, mods: crate::input::Mods) -> bool {
        use crate::input::{Key, Mods};
        if !self.quick_tags || mods != Mods::default() {
            return false;
        }
        match key {
            Key::Escape => self.quick_tags = false,
            Key::Char(c @ '1'..='9') => {
                if let Some(name) = self.tag_defs().get(c as usize - '1' as usize).map(|t| t.name.clone()) {
                    if let Some(items) = self.tag_items() {
                        self.effects.push(Effect::Tags(TagRequest::Toggle { items, name }));
                    }
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn quick_tag_hint(&self, text: &mut impl std::fmt::Write) {
        let _ = write!(text, "{}", S::SidebarTagQuickKeys.t());
        for (i, tag) in self.tag_defs().iter().take(9).enumerate() {
            let _ = write!(text, "  {} {}", i + 1, tag.name);
        }
    }

    pub fn remove_tags(&mut self) {
        let Some(items) = self.tag_items() else { return };
        self.effects.push(Effect::Tags(TagRequest::Clear(items)));
    }

    pub(super) fn taggable_here(&self) -> bool {
        if !self.tags_enabled() {
            return false;
        }
        let loc = &self.tab().view_loc;
        match loc.path().kind() {
            PathKind::Drive => true,
            PathKind::Unix => self.caps.unix_paths && matches!(loc, Location::Local(_)),
            _ => false,
        }
    }

    fn tag_items(&mut self) -> Option<Vec<FsPath>> {
        if !self.tags_enabled() {
            return None;
        }
        let items = self.selected_items();
        let result = match (items.is_empty(), self.taggable_here()) {
            (true, _) => Err(S::SidebarTagSelectItems.t()),
            (false, true) => self.item_paths(&items),
            _ => Err(tags::not_taggable(self.caps.unix_paths).t()),
        };
        result.map_err(|e| self.status(e)).ok()
    }

    pub(super) fn new_tag(&mut self, assign_selection: bool) {
        let assign = match assign_selection && !self.selected_items().is_empty() {
            true => match self.tag_items() {
                Some(items) => items,
                None => return,
            },
            false => Vec::new(),
        };
        if self.tag_defs().len() >= MAX_TAGS {
            return self.status_error(S::ErrorsTagsTooMany.t());
        }
        self.open_tag_pick(TagPick::Name { tag: None, assign }, "");
    }

    pub(super) fn open_tag_pick(&mut self, pick: TagPick, text: &str) {
        if !self.tags_enabled() {
            return;
        }
        let t = self.tags().clone();
        let name = |k: usize| t.defs.get(k).map_or("", |d| d.name.as_str());
        let rows = || t.defs.iter().enumerate().map(|(k, d)| (d.name.clone(), format!("{} · {}", tags::color_name(d.color), items_text(t.count(k))))).collect::<Vec<_>>();
        let plain = |titles: &[&str]| titles.iter().map(|s| (s.to_string(), String::new())).collect::<Vec<_>>();
        let items = match &pick {
            TagPick::Manage => [rows(), plain(&[S::MenuNewTag.t()])].concat(),
            TagPick::OpenAll if t.defs.is_empty() => return self.status(S::SidebarTagNoneYet.t()),
            TagPick::OpenAll => rows(),
            TagPick::Actions(_) => plain(&[S::MenuRename.t(), S::SidebarTagChangeColor.t(), S::MenuDelete.t()]),
            TagPick::Color { tag, .. } => {
                let current = tag.and_then(|k| t.defs.get(k)).map(|d| d.color);
                COLORS.iter().map(|&(n, c)| (n.t().to_owned(), if current == Some(c) { S::SidebarTagCurrent.t().to_owned() } else { String::new() })).collect()
            }
            TagPick::Delete(k) => vec![(crate::tr!(S::SidebarTagDeleteNamed, name = name(*k)), crate::trn!(P::SidebarTagRemovesFrom, t.count(*k))), (S::SettingsPageDialogCancel.t().into(), String::new())],
            TagPick::Name { .. } => Vec::new(),
        };
        self.open_pick(Palette::new(Pick::Tags(pick), items, text));
    }

    pub(super) fn tag_choose(&mut self, pick: TagPick, id: usize, now: Instant) {
        let n = self.tag_defs().len();
        match pick {
            TagPick::Manage if id == n => self.new_tag(false),
            TagPick::Manage => self.open_tag_pick(TagPick::Actions(id), ""),
            TagPick::OpenAll => self.open_all_tagged(id, now),
            TagPick::Actions(k) if id == 0 => {
                let name = self.tag_defs().get(k).map(|t| t.name.clone()).unwrap_or_default();
                self.open_tag_pick(TagPick::Name { tag: Some(k), assign: Vec::new() }, &name);
            }
            TagPick::Actions(k) if id == 1 => self.open_tag_pick(TagPick::Color { tag: Some(k), name: String::new(), assign: Vec::new() }, ""),
            TagPick::Actions(k) => self.open_tag_pick(TagPick::Delete(k), ""),
            TagPick::Color { tag: Some(k), .. } => self.effects.push(Effect::Tags(TagRequest::Recolor { tag: k, color: COLORS[id].1 })),
            TagPick::Color { tag: None, name, assign } => self.effects.push(Effect::Tags(TagRequest::Create { name, color: COLORS[id].1, assign })),
            TagPick::Delete(k) if id == 0 => self.effects.push(Effect::Tags(TagRequest::Delete(k))),
            TagPick::Delete(_) | TagPick::Name { .. } => {}
        }
    }

    pub(super) fn tag_input(&mut self, pick: TagPick, text: &str) {
        let TagPick::Name { tag, assign } = pick else { return };
        match (tags::validate_name(self.tag_defs(), text, tag), tag) {
            (Err(e), _) => {
                self.status_error(e);
                self.open_tag_pick(TagPick::Name { tag, assign }, text);
            }
            (Ok(name), Some(k)) => self.effects.push(Effect::Tags(TagRequest::Rename { tag: k, name })),
            (Ok(name), None) => self.open_tag_pick(TagPick::Color { tag: None, name, assign }, ""),
        }
    }

    pub(super) fn show_tag(&mut self, k: usize) {
        if let Some(t) = self.tag_defs().get(k) {
            let q = tags::query_for(&t.name);
            self.search_for(&q);
        }
    }

    pub(super) fn open_all_tagged(&mut self, k: usize, now: Instant) {
        if !self.tags_enabled() {
            return;
        }
        let items: Vec<(FsPath, bool)> = self.tags().files.iter().filter(|f| f.present && f.mask & (1 << k) != 0).map(|f| (f.path.clone(), f.meta.attrs & attr::DIR != 0)).collect();
        let total = items.len();
        if total == 0 {
            return self.status(S::SidebarTagNoneAvailable.t());
        }
        let (dirs, files): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| i.1);
        let tab = self.tab().id;
        for (path, _) in files.iter().take(MAX_OPEN) {
            self.effects.push(Effect::Provider { provider: ProviderId::Local, req: ProviderRequest::Open { tab, path: path.clone() } });
        }
        let routes: Vec<Route> = dirs.into_iter().take(MAX_OPEN).map(|(p, _)| Route { folder: Location::from_local(p), select: None }).collect();
        let opened = routes.len() + files.len().min(MAX_OPEN);
        if !routes.is_empty() {
            self.dispatch(routes, OpenTarget::NewTab, now);
        }
        if opened < total {
            self.status(crate::trn!(P::SidebarTagOpenedSome, total, opened = opened));
        }
    }

    pub(super) fn tags_moved(&mut self, provider: &ProviderId, r: &OpReport) {
        let copy = match r.op {
            FileOp::Copy { .. } => true,
            FileOp::Move { .. } | FileOp::Rename { .. } | FileOp::MoveTo(_) | FileOp::Restore(_) | FileOp::Trash(_) | FileOp::Flatten(_) => false,
            _ => return,
        };
        if copy && !self.tags_enabled() || !self.tags().any() {
            return;
        }
        let windows = |p: &FsPath| Location::on(provider, p.clone()).to_windows();
        let pairs: Vec<(FsPath, FsPath)> = r.items.iter().filter_map(|(a, b)| Some((windows(a)?, windows(b)?))).collect();
        if !pairs.is_empty() {
            self.effects.push(Effect::Tags(TagRequest::Moved { pairs, copy }));
        }
    }

    fn drop_tag_bit(&mut self, k: usize) {
        for v in self.tabs.all_mut().filter_map(|t| t.view.as_mut()) {
            let changes: Vec<(u32, u32)> = v.listing().entries.iter().enumerate().filter(|(_, e)| e.tags != 0).map(|(i, e)| (i as u32, tags::remove_bit(e.tags, k))).collect();
            v.set_tags(&changes);
        }
    }

    pub(super) fn apply_tag_fixes(&mut self, now: Instant) {
        if self.tag_fixes.is_empty() {
            return;
        }
        let fixes = std::mem::take(&mut self.tag_fixes);
        let (mut open, mut found) = (vec![false; fixes.len()], vec![false; fixes.len()]);
        for t in self.tabs.all_mut() {
            let expected: Vec<bool> = match &t.view_loc {
                Location::Local(dir) => fixes.iter().map(|(path, ..)| key_under(dir, path).is_some_and(|key| key.is_nested() && t.expects_folder(&key.scope))).collect(),
                _ => continue,
            };
            let (Location::Local(dir), Some(v)) = (&t.view_loc, t.view.as_mut()) else { continue };
            let mut changes = Vec::new();
            let (mut nested, mut keys) = (Vec::new(), Vec::new());
            for (k, (path, mask, _)) in fixes.iter().enumerate() {
                let Some(key) = key_under(dir, path) else { continue };
                if !key.is_nested() {
                    open[k] = true;
                    if let Some(i) = v.find(&key.name) {
                        changes.push((i, *mask));
                        found[k] = true;
                    }
                } else if expected[k] {
                    open[k] = true;
                    nested.push(k);
                    keys.push(key);
                }
            }
            for (k, i) in nested.into_iter().zip(v.locate_live(&keys)) {
                if let Some(i) = i {
                    changes.push((i, fixes[k].1));
                    found[k] = true;
                }
            }
            self.dirty |= !changes.is_empty();
            v.set_tags(&changes);
        }
        self.tag_fixes = fixes.into_iter().enumerate().filter(|(k, f)| open[*k] && !found[*k] && f.2 > now).map(|(_, f)| f).collect();
    }

    pub(super) fn tag_text(&self, s: &mut impl std::fmt::Write, mask: u32) {
        for (n, t) in tags::bits(mask).filter_map(|k| self.tag_defs().get(k)).enumerate() {
            let _ = write!(s, "{}{}", if n > 0 { ", " } else { "" }, t.name);
        }
    }

    pub(super) fn group_color(&self, v: &DirView, gr: &Group) -> Option<Color> {
        if v.snap().view.group.field != GroupField::Tag {
            return None;
        }
        let mask = v.listing().entries[gr.first as usize].tags;
        self.tag_defs().get(sort::first_tag(mask) as usize).map(|t| Color::rgb(t.color))
    }

    pub(super) fn mark_reserve(&self, mask: u32) -> f32 {
        let count = if mask == 0 { 0 } else { tags::bits(mask).filter_map(|k| self.tag_defs().get(k)).take(MAX_MARKS).count() };
        let (d, gap) = (self.cs(MARK), self.cs(MARK_GAP));
        if count == 0 {
            0.0
        } else {
            count as f32 * (d + gap) + gap
        }
    }

    pub(super) fn name_marks<B: TextBackend>(&self, g: &mut Gfx<B>, e: &Entry, font: FontStyle) -> (f32, f32) {
        let gap = self.cs(MARK_GAP);
        let icons = FontStyle::new(FontFamily::Icons, (font.px() * 0.85).round(), false);
        let cloud_w = cloud_mark(e.attrs).map_or(0.0, |(glyph, _)| (g.measure(glyph, icons) + 2.0 * gap).round());
        (cloud_w, cloud_w + self.mark_reserve(e.tags))
    }

    pub(super) fn draw_name<B: TextBackend>(&self, g: &mut Gfx<B>, p: &Parts, text: &str, e: &Entry, font: FontStyle, color: Color) -> f32 {
        let (r, m, mask) = (p.name, g.metrics(font), e.tags);
        let baseline = (r.y + (r.h + m.ascent - m.descent) / 2.0).round();
        let marks = || tags::bits(mask).filter_map(|k| self.tag_defs().get(k)).take(MAX_MARKS);
        let count = if mask == 0 { 0 } else { marks().count() };
        let (d, gap) = (self.cs(MARK), self.cs(MARK_GAP));
        let cloud = cloud_mark(e.attrs);
        let icons = FontStyle::new(FontFamily::Icons, (font.px() * 0.85).round(), false);
        let (cloud_w, reserve) = self.name_marks(g, e, font);
        let x = if p.center { r.x + ((r.w - reserve - g.measure(text, font)) / 2.0).max(0.0).round() } else { r.x };
        let max_w = (r.right() - x - reserve).max(0.0);
        let needle = self.tab().view.as_ref().and_then(|v| v.filter_needle());
        let w = match needle.and_then(|q| super::fuzzy::fuzzy(q, text)) {
            Some(m) => {
                let accent = self.look.palette.area(crate::theme::Area::Files).accent;
                super::widgets::Paint::new(g, self.look.palette.area(crate::theme::Area::Files), self.scale).marked((x, baseline), text, &m.ranges, font, (color, accent), max_w)
            }
            None => g.text(x, baseline, text, font, color, max_w),
        };
        if let Some((glyph, pinned)) = cloud {
            let ink = if pinned { self.look.palette.area(crate::theme::Area::Files).teal } else { color };
            g.text(x + w + 2.0 * gap, baseline, glyph, icons, ink, cloud_w);
        }
        let y = r.y + ((r.h - d) / 2.0).round();
        for (k, t) in marks().enumerate() {
            g.dl.round_rect(Rect::new((x + w + cloud_w + 2.0 * gap + k as f32 * (d + gap)).round(), y, d, d), Color::rgb(t.color), d / 2.0);
        }
        x + w + if count == 0 && cloud.is_none() { 0.0 } else { reserve }
    }
}

#[cfg(not(windows))]
pub(super) fn cloud_mark(_attrs: u32) -> Option<(&'static str, bool)> {
    None
}

#[cfg(windows)]
pub(super) fn cloud_mark(attrs: u32) -> Option<(&'static str, bool)> {
    match () {
        _ if attrs & attr::PINNED != 0 => Some((G_ON_DEVICE, true)),
        _ if attrs & attr::NOT_LOCAL != 0 => Some((G_CLOUD, false)),
        _ => None,
    }
}

#[cfg(test)]
#[path = "../../test/ui/tags.rs"]
mod tests;
