use super::actions::{Group, ACTIONS};
use super::a11y::LEAF;
use super::edit::EditAction;
use super::field::{Field, FieldKey};
use super::fuzzy::fuzzy;
use super::goto::Go;
use super::settings_page::SettingPick;
use super::tags::TagPick;
use super::widgets::{baseline, Button, Ghost, Paint};
use super::{App, Effect, Glide, Hit, G_CLOSE, G_SORT_DOWN, G_SORT_UP, TAB_H, TOOL_H};
use crate::a11y::{Role, Tree};
use crate::hash;
use crate::i18n::S;
use crate::input::{Key, Mods};
use crate::path::FsPath;
use crate::render::Rect;
use crate::text::{FontStyle, Gfx, TextBackend};
use crate::theme::{ink_on, Theme};
use std::cmp::Reverse;
use std::ops::Range;
use std::time::Instant;

const MIN_W: f32 = 360.0;
const ROW_H: f32 = 30.0;
const DESC_ROW_H: f32 = 46.0;
const FIELD_H: f32 = 32.0;
const TOP_GAP: f32 = 8.0;
const EDGE: f32 = 12.0;
const HINT_H: f32 = 36.0;
const TITLE_SHARE: f32 = 0.7;
const SCROLL_W: f32 = 14.0;
const CRUMB_W: f32 = 320.0;
const TABS_W: f32 = 380.0;
const GO_W: f32 = 720.0;
const DESC_PENALTY: i32 = 100_000;
const G_SEARCH: &str = "\u{E721}";
const G_DESCRIBE: &str = "\u{E8A5}";
const G_SHORTCUTS: &str = "\u{E8AC}";
const CHIP: f32 = 24.0;
const SUGGESTED_COMMANDS: usize = 3;
const PALETTE_DIALOG: u64 = 18;
const COMMAND_QUERY: u64 = 19;
const COMMAND_RESULTS: u64 = 20;
const ADDRESS_EDIT: u64 = 21;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CommandUsage(Vec<(String, u32)>);

impl CommandUsage {
    pub fn sanitized(mut self) -> Self {
        let mut seen = crate::hash::FxHashSet::default();
        self.0.retain(|(id, count)| *count != 0 && super::actions::index(id).is_some_and(|i| seen.insert(i)));
        self
    }

    fn record(&mut self, id: &str) {
        let count = self.0.iter().position(|(name, _)| name == id).map_or(0, |i| self.0.remove(i).1);
        self.0.insert(0, (id.to_owned(), count.saturating_add(1)));
    }

    fn suggestions(&self, ids: &[usize], live: &[bool]) -> Vec<usize> {
        let mut candidates: Vec<_> = self.0.iter().filter_map(|(id, count)| ids.iter().zip(live).position(|(&i, &enabled)| enabled && ACTIONS[i].id == id).map(|i| (i, *count))).collect();
        let recent = candidates.len().min(SUGGESTED_COMMANDS);
        candidates[recent..].sort_by_key(|&(_, count)| Reverse(count));
        candidates.into_iter().take(recent + SUGGESTED_COMMANDS).map(|(i, _)| i).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Line {
    Header(Group),
    Item(usize, Vec<Range<usize>>, Vec<Range<usize>>),
    Shell(u32, String),
}

#[derive(Default)]
pub(super) struct Commands {
    pub lines: Vec<Line>,
    pub collapsed: Vec<Group>,
    pub descriptions: bool,
    groups: Vec<Group>,
    suggested: Vec<usize>,
    shell: Option<(u64, Vec<(u32, String)>)>,
    shown: Vec<&'static str>,
    caps: Vec<Vec<String>>,
    pub live: Vec<bool>,
    pub turns: Vec<(Group, super::widgets::Tween)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Pick {
    Commands,
    NewItem,
    Shortcut(FsPath),
    Stream(FsPath),
    FolderIcon(FsPath),
    Encoding(FsPath),
    NewLibrary,
    Library(FsPath),
    LibraryAdd(FsPath),
    Tags(TagPick),
    Setting(SettingPick),
    Server,
    Label(FsPath),
    GoTo,
    Crumb(usize),
    Tabs,
    SaveLayout,
    LoadLayout,
    SavedFilters,
    Keys(usize),
    OpenWith(Box<super::open_with::Chooser>),
    OpenWithCommand(Box<super::open_with::Chooser>),
}

impl Pick {
    fn placeholder(&self) -> &'static str {
        match self {
            Pick::Encoding(_) => S::PalettePlaceholderEncoding.t(),
            Pick::Commands => S::PalettePlaceholderCommands.t(),
            Pick::NewItem => S::PalettePlaceholderNewItem.t(),
            Pick::Shortcut(_) => S::PalettePlaceholderShortcut.t(),
            Pick::Stream(_) => S::PalettePlaceholderStream.t(),
            Pick::FolderIcon(_) => S::PalettePlaceholderFolderIcon.t(),
            Pick::NewLibrary => S::PalettePlaceholderNewLibrary.t(),
            Pick::Library(_) => S::PalettePlaceholderLibrary.t(),
            Pick::LibraryAdd(_) => S::PalettePlaceholderLibraryAdd.t(),
            Pick::Tags(t) => t.placeholder(),
            Pick::Setting(p) => p.placeholder(),
            Pick::Server if cfg!(windows) => S::SidebarDriveServerPromptWindows.t(),
            Pick::Label(_) => S::SidebarDriveLabelPrompt.t(),
            Pick::Server => S::SidebarDriveServerPrompt.t(),
            Pick::GoTo | Pick::Crumb(_) => S::AddressGotoPlaceholder.t(),
            Pick::Tabs => S::MenusSearchTabsShort.t(),
            Pick::SaveLayout => S::MenusSaveLayoutPlaceholder.t(),
            Pick::LoadLayout => S::MenusLoadLayoutPlaceholder.t(),
            Pick::SavedFilters => S::ActionsFilterSaved.t(),
            Pick::Keys(_) => S::PalettePlaceholderCommands.t(),
            Pick::OpenWith(_) => S::OpenWithFilter.t(),
            Pick::OpenWithCommand(_) => S::OpenWithCommand.t(),
        }
    }

    fn empty(&self) -> &'static str {
        match self {
            Pick::Commands => S::PaletteEmptyCommands.t(),
            Pick::NewItem => S::PaletteEmptyNewItem.t(),
            Pick::Encoding(_) => S::PaletteEmptyEncoding.t(),
            Pick::Shortcut(_) => S::PaletteEmptyShortcut.t(),
            Pick::Stream(_) => S::PaletteEmptyStream.t(),
            Pick::FolderIcon(_) => S::PaletteEmptyFolderIcon.t(),
            Pick::NewLibrary => S::PaletteEmptyNewLibrary.t(),
            Pick::Library(_) => S::PaletteEmptyLibrary.t(),
            Pick::LibraryAdd(_) => S::PaletteEmptyLibraryAdd.t(),
            Pick::Tags(t) => t.empty(),
            Pick::Setting(p) => p.empty(),
            Pick::Server => S::SidebarDriveServerEnter.t(),
            Pick::Label(_) => S::SidebarDriveLabelEnter.t(),
            Pick::GoTo | Pick::Crumb(_) => S::AddressGotoEmpty.t(),
            Pick::Tabs => S::MenusNoTabs.t(),
            Pick::SaveLayout => S::MenusSaveLayoutHint.t(),
            Pick::LoadLayout => S::MenusNoLayouts.t(),
            Pick::SavedFilters => S::FilterNoSaved.t(),
            Pick::Keys(_) => S::PaletteEmptyCommands.t(),
            Pick::OpenWith(_) => S::OpenWithNone.t(),
            Pick::OpenWithCommand(_) => S::OpenWithCommand.t(),
        }
    }

    fn edits_keys(&self) -> bool {
        matches!(self, Pick::Keys(_) | Pick::Setting(SettingPick::Capture { .. } | SettingPick::ResetKeys))
    }

    fn is_input(&self) -> bool {
        matches!(self, Pick::Shortcut(_) | Pick::Stream(_) | Pick::FolderIcon(_) | Pick::NewLibrary | Pick::LibraryAdd(_) | Pick::Server | Pick::Label(_) | Pick::SaveLayout | Pick::OpenWithCommand(_))
            || matches!(self, Pick::Tags(t) if t.is_input())
            || matches!(self, Pick::Setting(p) if p.is_input())
    }
}

pub(super) struct Palette {
    pub pick: Pick,
    pub titles: Vec<String>,
    pub(super) field: Field,
    pub matches: Vec<usize>,
    pub marks: Vec<Vec<Range<usize>>>,
    pub keys: Vec<String>,
    alts: Vec<&'static str>,
    descs: Vec<String>,
    pub ids: Vec<usize>,
    pub sel: usize,
    pub first: usize,
    shift: f32,
    pub(super) scroll: Glide,
    list: Rect,
    pub rect: Rect,
    field_rect: Rect,
    close: Rect,
    arrows: [Rect; 2],
    track: Rect,
    hints: Rect,
    pub page: usize,
    pub rows: Vec<Rect>,
    opened: Option<Instant>,
    pub commands: Option<Commands>,
    describe: Rect,
    pub go: Option<Go>,
    pub placeholder: Option<String>,
}

fn described(query: &str, desc: &str) -> Option<i32> {
    let limit = query.chars().filter(|c| !c.is_whitespace()).count().div_ceil(3).max(1);
    fuzzy(query, desc).filter(|m| m.ranges.len() <= limit).map(|m| m.score - DESC_PENALTY)
}

fn rank<'a>(query: &str, items: impl Iterator<Item = (&'a str, &'a str, &'a str)>) -> Vec<(usize, Vec<Range<usize>>)> {
    let mut scored: Vec<(i32, usize, Vec<Range<usize>>)> = items
        .enumerate()
        .filter_map(|(i, (t, alt, d))| {
            let own = fuzzy(query, t).map(|m| (m.score, i, m.ranges));
            let other = fuzzy(query, alt).map(|m| (m.score, i, Vec::new()));
            match (own, other) {
                (Some(a), Some(b)) => Some(if b.0 > a.0 { b } else { a }),
                (a, b) => a.or(b).or_else(|| described(query, d).map(|s| (s, i, Vec::new()))),
            }
        })
        .collect();
    scored.sort_by_key(|&(s, i, _)| (Reverse(s), i));
    scored.into_iter().map(|(_, i, r)| (i, r)).collect()
}

fn searched_description(i: usize) -> String {
    let (local, en) = (ACTIONS[i].desc.t(), ACTIONS[i].desc.en());
    if local == en {
        en.to_owned()
    } else {
        format!("{local} {en}")
    }
}

fn desc_marks(query: &str, desc: &str) -> Vec<Range<usize>> {
    let limit = query.chars().filter(|c| !c.is_whitespace()).count().div_ceil(3).max(1);
    fuzzy(query, desc).filter(|m| m.ranges.len() <= limit).map(|m| m.ranges).unwrap_or_default()
}

fn keys_chip(row: Rect, scale: f32) -> Rect {
    let s = |v: f32| (v * scale).round();
    Rect::new(row.right() - s(8.0) - s(CHIP), row.y + ((row.h - s(CHIP)) / 2.0).round(), s(CHIP), s(CHIP))
}

pub(super) fn popup_top(scale: f32, h: f32, fixed: f32) -> f32 {
    let s = |v: f32| (v * scale).round();
    (s(TAB_H) + s(TOOL_H) + s(TOP_GAP)).min((h - s(EDGE) - fixed).max(s(EDGE)))
}

pub fn matches(query: &str) -> Vec<usize> {
    let descs: Vec<String> = (0..ACTIONS.len()).map(searched_description).collect();
    rank(query, ACTIONS.iter().zip(&descs).map(|(a, d)| (a.title.t(), a.title.en(), d.as_str()))).into_iter().map(|(i, _)| i).collect()
}

impl Palette {
    pub(super) fn new(pick: Pick, items: Vec<(String, String)>, text: &str) -> Self {
        let (titles, keys): (Vec<String>, Vec<String>) = items.into_iter().unzip();
        let ids = (0..titles.len()).collect();
        let mut p = Self {
            pick,
            titles,
            field: Field::default(),
            matches: Vec::new(),
            marks: Vec::new(),
            keys,
            alts: Vec::new(),
            descs: Vec::new(),
            ids,
            sel: 0,
            first: 0,
            shift: 0.0,
            scroll: Glide::default(),
            list: Rect::default(),
            rect: Rect::default(),
            field_rect: Rect::default(),
            close: Rect::default(),
            arrows: [Rect::default(); 2],
            track: Rect::default(),
            hints: Rect::default(),
            page: 1,
            rows: Vec::new(),
            opened: None,
            commands: None,
            describe: Rect::default(),
            go: None,
            placeholder: None,
        };
        p.field.edit.set(text);
        p.field.edit.select_all();
        p.refresh();
        p
    }

    fn commands(app: &App) -> Self {
        let mut ids: Vec<usize> = (0..ACTIONS.len()).filter(|&i| app.supports(ACTIONS[i].id)).collect();
        ids.sort_by_key(|&i| Group::ALL.iter().position(|&g| g == ACTIONS[i].group));
        let mut p = Self::new(Pick::Commands, ids.iter().map(|&i| (ACTIONS[i].title.t().to_owned(), app.settings.keymap.text(i))).collect(), "");
        p.alts = ids.iter().map(|&i| ACTIONS[i].title.en()).collect();
        p.descs = ids.iter().map(|&i| searched_description(i)).collect();
        p.commands = Some(Commands {
            descriptions: app.prefs.command_descriptions,
            groups: ids.iter().map(|&i| ACTIONS[i].group).collect(),
            shown: ids.iter().map(|&i| if ACTIONS[i].id == "git.sync" && !app.git_can_sync() { S::GitErrorNoUpstream.t() } else { ACTIONS[i].desc.t() }).collect(),
            caps: ids.iter().map(|&i| app.settings.keymap.shown(i)).collect(),
            live: ids.iter().map(|&i| app.available(ACTIONS[i].id)).collect(),
            ..Default::default()
        });
        p.ids = ids;
        if let Some(c) = &mut p.commands {
            c.suggested = app.command_usage().suggestions(&p.ids, &c.live);
        }
        p.refresh();
        p
    }

    pub(super) fn set_descs(&mut self, descs: Vec<String>) {
        self.descs = descs;
        self.refresh();
    }

    fn unit(&self) -> f32 {
        if self.commands.as_ref().is_some_and(|c| c.descriptions) || self.pick == Pick::Tabs {
            DESC_ROW_H
        } else {
            ROW_H
        }
    }

    fn command_lines(&mut self) {
        let query = self.field.text().to_owned();
        let Some(c) = &mut self.commands else { return };
        c.lines.clear();
        if let Some((_, commands)) = &c.shell {
            let query = query.trim_start().get(5..).unwrap_or_default().trim();
            c.lines.extend(commands.iter().filter(|(_, label)| fuzzy(query, label).is_some()).map(|(id, label)| Line::Shell(*id, label.clone())));
        } else if query.trim().is_empty() {
            if !c.suggested.is_empty() {
                c.lines.push(Line::Header(Group::CommandUsage));
                if !c.collapsed.contains(&Group::CommandUsage) {
                    c.lines.extend(c.suggested.iter().map(|&k| Line::Item(k, Vec::new(), Vec::new())));
                }
            }
            for g in Group::ALL {
                let items: Vec<usize> = (0..c.groups.len()).filter(|&k| c.groups[k] == g).collect();
                if items.is_empty() {
                    continue;
                }
                c.lines.push(Line::Header(g));
                if !c.collapsed.contains(&g) {
                    c.lines.extend(items.into_iter().map(|k| Line::Item(k, Vec::new(), Vec::new())));
                }
            }
        } else {
            let alts = self.alts.iter().copied();
            let ranked = rank(&query, self.titles.iter().map(String::as_str).zip(alts).zip(&self.descs).map(|((t, a), d)| (t, a, d.as_str())));
            c.lines.extend(ranked.into_iter().map(|(k, marks)| Line::Item(k, marks, desc_marks(&query, c.shown[k]))));
        }
        let n = c.lines.len();
        self.matches = (0..n).collect();
        self.marks = vec![Vec::new(); n];
        self.sel = 0;
        self.scroll.snap(0.0);
    }

    fn fold(&mut self, g: Group) {
        let Some(c) = &mut self.commands else { return };
        match c.collapsed.iter().position(|&x| x == g) {
            Some(k) => {
                c.collapsed.remove(k);
            }
            None => c.collapsed.push(g),
        }
        let pos = self.scroll.pos;
        self.command_lines();
        let at = self.commands.as_ref().and_then(|c| c.lines.iter().position(|l| *l == Line::Header(g))).unwrap_or(0);
        self.scroll.snap(pos.min(self.max_scroll()));
        self.select(at as isize);
    }

    fn refresh(&mut self) {
        if self.go.is_some() {
            return;
        }
        if self.commands.is_some() {
            return self.command_lines();
        }
        let alts = self.alts.iter().copied().chain(std::iter::repeat(""));
        let descs = self.descs.iter().map(String::as_str).chain(std::iter::repeat(""));
        let suggests = self.pick.is_input() && !self.titles.is_empty();
        let ranked = if suggests {
            let found = rank(self.field.text(), self.titles.iter().map(String::as_str).zip(alts).zip(descs).map(|((t, a), d)| (t, a, d)));
            if found.is_empty() {
                (0..self.titles.len()).map(|i| (i, Vec::new())).collect()
            } else {
                found
            }
        } else if self.pick.is_input() {
            Vec::new()
        } else if matches!(self.pick, Pick::Setting(SettingPick::Capture { .. })) {
            (0..self.titles.len()).map(|i| (i, Vec::new())).collect()
        } else {
            rank(self.field.text(), self.titles.iter().map(String::as_str).zip(alts).zip(descs).map(|((t, a), d)| (t, a, d)))
        };
        (self.matches, self.marks) = ranked.into_iter().unzip();
        self.sel = if suggests { usize::MAX } else { 0 };
        self.scroll.snap(0.0);
    }

    pub(super) fn chosen(&self, row: usize) -> Option<&str> {
        self.matches.get(row).and_then(|&k| self.descs.get(k)).map(String::as_str)
    }

    fn max_scroll(&self) -> f32 {
        self.matches.len().saturating_sub(self.page) as f32 * self.unit()
    }

    pub(super) fn select(&mut self, to: isize) {
        let n = self.matches.len() as isize;
        if n == 0 {
            return;
        }
        let to = if self.sel == usize::MAX { to.max(-1) } else { to };
        self.sel = to.rem_euclid(n) as usize;
        let unit = self.unit();
        let top = self.sel as f32 * unit;
        let view = self.page as f32 * unit;
        if top < self.scroll.target {
            self.scroll.target = top;
        } else if top + unit > self.scroll.target + view {
            self.scroll.target = top + unit - view;
        }
    }

    pub(super) fn select_row(&mut self, k: usize) {
        self.select(k.min(self.matches.len().saturating_sub(1)) as isize);
    }

    pub(super) fn row_action(&self, i: usize) -> Option<usize> {
        let c = self.commands.as_ref()?;
        match c.lines.get(*self.matches.get(i)?)? {
            Line::Item(k, ..) => self.ids.get(*k).copied(),
            Line::Header(_) | Line::Shell(..) => None,
        }
    }

    fn accessible_command(&self, row: usize) -> Option<(u64, &Line, Rect)> {
        let bounds = *self.rows.get(row.checked_sub(self.first)?)?;
        let top = bounds.y.max(self.list.y);
        let height = bounds.bottom().min(self.list.bottom()) - top;
        if height <= 0.0 || bounds.w <= 0.0 {
            return None;
        }
        let c = self.commands.as_ref()?;
        let index = *self.matches.get(row)?;
        let line = c.lines.get(index)?;
        let id = match line {
            Line::Header(group) => hash::hash(&("palette-group", *group as u8)),
            Line::Item(k, ..) => {
                let suggested = index <= c.suggested.len() && matches!(c.lines.first(), Some(Line::Header(Group::CommandUsage))) && !c.collapsed.contains(&Group::CommandUsage);
                hash::hash(&("palette-command", ACTIONS[self.ids[*k]].id, suggested))
            }
            Line::Shell(command, _) => hash::hash(&("palette-shell", c.shell.as_ref()?.0, command)),
        };
        Some((id | LEAF, line, Rect::new(bounds.x, top, bounds.w, height)))
    }

    fn rebinds(&self, i: usize) -> Option<usize> {
        self.row_action(i).filter(|&a| ACTIONS[a].rebindable())
    }

    fn reload_keys(&mut self, keymap: &super::keymap::Keymap) {
        self.keys = self.ids.iter().map(|&i| keymap.text(i)).collect();
        if let Some(c) = &mut self.commands {
            c.caps = self.ids.iter().map(|&i| keymap.shown(i)).collect();
        }
    }
}

impl App {
    fn cancel_palette_shell(&mut self) {
        if let Some((ticket, _)) = self.nav.palette.as_mut().and_then(|p| p.commands.as_mut()).and_then(|p| p.shell.take()) {
            self.effects.push(Effect::PaletteShellPick { ticket, command: None });
        }
    }

    fn update_palette_shell(&mut self) {
        let Some(p) = self.nav.palette.as_ref().filter(|p| p.commands.is_some()) else { return };
        let text = p.field.text().trim_start();
        let wanted = !self.caps.unix_paths && text.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("shell")) && text.get(5..).is_some_and(|s| s.is_empty() || s.starts_with(char::is_whitespace));
        let running = p.commands.as_ref().is_some_and(|c| c.shell.is_some());
        if !wanted {
            if running {
                self.cancel_palette_shell();
                if let Some(p) = &mut self.nav.palette {
                    p.refresh();
                }
            }
        } else if !running {
            let menu = if self.search_active() {
                self.search_shell_target()
            } else if !self.in_bin() && self.archive_view().is_none() {
                let items = self.selected_items();
                (!items.is_empty() && items.len() <= 256).then(|| self.shell_target(&items, true, false).ok()).flatten()
            } else {
                None
            };
            let Some(mut menu) = menu else { return };
            if !self.caps.is_native(&menu.dir) {
                return;
            }
            self.palette_shell_id += 1;
            let ticket = self.palette_shell_id;
            if let Some(p) = &mut self.nav.palette {
                let Some(commands) = &mut p.commands else { return };
                menu.x = p.rect.x;
                menu.y = p.rect.bottom();
                commands.shell = Some((ticket, Vec::new()));
                p.refresh();
            }
            self.effects.push(Effect::PaletteShell { ticket, menu });
        }
    }

    pub(super) fn receive_palette_shell(&mut self, ticket: u64, items: &[super::MenuItem], ids: &[u32]) {
        fn flatten(items: &[super::MenuItem], path: &str, ids: &mut impl Iterator<Item = u32>, out: &mut Vec<(u32, String)>) {
            for item in items {
                match item {
                    super::MenuItem::Command { label, disabled, .. } => {
                        if let Some(id) = ids.next().filter(|_| !disabled) {
                            let label = crate::tr!(S::PaletteShellCommand, command = format_args!("{path}{label}"));
                            out.push((id, label));
                        }
                    }
                    super::MenuItem::Submenu { label, items } => flatten(items, &format!("{path}{label} › "), ids, out),
                    _ => {}
                }
            }
        }
        let Some(p) = &mut self.nav.palette else { return };
        let Some((_, choices)) = p.commands.as_mut().and_then(|c| c.shell.as_mut()).filter(|(current, _)| *current == ticket) else { return };
        choices.clear();
        flatten(items, "", &mut ids.iter().copied(), choices);
        p.refresh();
        self.layout();
        self.dirty = true;
    }

    pub fn command_usage(&self) -> CommandUsage {
        self.command_usage.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn share_command_usage(&mut self, usage: std::sync::Arc<std::sync::Mutex<CommandUsage>>) {
        self.command_usage = usage;
    }

    fn record_command_use(&self, id: &str) {
        if id != "palette.show" && self.available(id) {
            self.command_usage.lock().unwrap_or_else(|e| e.into_inner()).record(id);
        }
    }

    pub(super) fn open_palette(&mut self) {
        self.nav.back = None;
        self.open_pick(Palette::commands(self));
    }

    pub(super) fn palette_shortcuts(&mut self, i: usize) {
        if let Some(a) = self.nav.palette.as_ref().and_then(|p| p.rebinds(i)) {
            if let Some(p) = &mut self.nav.palette {
                p.select_row(i);
            }
            self.edit_shortcuts(a);
        }
    }

    fn back_to_commands(&mut self) {
        if self.nav.palette.is_some() {
            return;
        }
        let Some(mut p) = self.nav.back.take() else { return };
        p.reload_keys(&self.settings.keymap);
        self.nav.palette = Some(*p);
        self.layout();
        self.dirty = true;
    }

    pub(super) fn open_pick(&mut self, p: Palette) {
        self.cancel_palette_shell();
        let same = self.nav.palette.as_ref().is_some_and(|open| open.pick == p.pick);
        self.nav.palette = None;
        if !same {
            self.nav.palette = Some(p);
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn toggle_descriptions(&mut self) {
        self.prefs.command_descriptions = !self.prefs.command_descriptions;
        if let Some(p) = &mut self.nav.palette {
            if let Some(c) = &mut p.commands {
                c.descriptions = self.prefs.command_descriptions;
                let sel = p.sel as isize;
                p.scroll.snap(0.0);
                p.select(sel);
                p.scroll.snap(p.scroll.target);
            }
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn close_palette(&mut self) {
        self.cancel_palette_shell();
        let editing = self.nav.palette.take().is_some_and(|p| p.pick.edits_keys());
        match editing {
            true => self.back_to_commands(),
            false => self.nav.back = None,
        }
        self.dirty = true;
    }

    pub(super) fn run_palette_item(&mut self, index: usize, now: Instant) {
        if self.go_open() {
            return self.go_activate(index, now);
        }
        let Some(p) = self.nav.palette.take() else { return };
        self.dirty = true;
        if p.pick.is_input() {
            let text = p.chosen(index).unwrap_or(p.field.text().trim()).to_owned();
            if matches!(&p.pick, Pick::Setting(sp) if !self.setting_accepts(sp, &text)) {
                self.nav.palette = Some(p);
                return;
            }
            return self.submit_pick(p.pick, &text);
        }
        let Some(&id) = p.matches.get(index) else {
            self.nav.palette = Some(p);
            return;
        };
        if let Some(c) = &p.commands {
            match c.lines.get(id) {
                Some(Line::Header(g)) => {
                    let g = *g;
                    let mut p = p;
                    p.fold(g);
                    self.nav.palette = Some(p);
                    self.layout();
                }
                Some(Line::Shell(command, _)) => {
                    if let Some((ticket, _)) = &c.shell {
                        self.effects.push(Effect::PaletteShellPick { ticket: *ticket, command: Some(*command) });
                    }
                }
                Some(Line::Item(k, ..)) if c.live[*k] => {
                    self.record_command_use(ACTIONS[p.ids[*k]].id);
                    self.invoke_action(p.ids[*k], now);
                }
                _ => self.nav.palette = Some(p),
            }
            return;
        }
        let query = p.field.text().to_owned();
        match p.pick {
            Pick::OpenWith(c) => self.chooser_row(*c, id, index, &query),
            Pick::Encoding(archive) => self.set_encoding(&archive, id, now),
            Pick::Library(lib) => self.library_row(lib, &p.titles[id], false),
            Pick::Tags(t) => self.tag_choose(t, id, now),
            Pick::Setting(p) => {
                self.setting_choose(p, id);
                self.back_to_commands();
            }
            Pick::Keys(a) => {
                self.shortcut_choose(a, id);
                self.back_to_commands();
            }
            Pick::Tabs => self.choose_tab_row(id, now),
            Pick::LoadLayout => self.load_layout(&p.titles[id]),
            Pick::SavedFilters => self.choose_saved_filter(&p.titles[id]),
            _ => self.new_item(id),
        }
    }

    fn remove_palette_item(&mut self) -> bool {
        if let Some(p) = self.nav.palette.take_if(|p| p.pick == Pick::SavedFilters && p.field.text().is_empty()) {
            if let Some(&id) = p.matches.get(p.sel) {
                self.remove_saved_filter(&p.titles[id]);
            }
            self.open_saved_filters();
            return true;
        }
        if let Some(p) = self.nav.palette.as_ref().filter(|p| matches!(p.pick, Pick::Keys(_))) {
            if let (Pick::Keys(a), Some(&row)) = (&p.pick, p.matches.get(p.sel)) {
                let a = *a;
                self.shortcut_remove(a, row);
            }
            return true;
        }
        if let Some(p) = self.nav.palette.take_if(|p| p.pick == Pick::LoadLayout && p.field.text().is_empty()) {
            if let Some(&id) = p.matches.get(p.sel) {
                let name = p.titles[id].clone();
                self.delete_layout(&name);
            }
            if !self.settings.opts.layouts.is_empty() {
                self.ask_load_layout();
            }
            return true;
        }
        let Some(p) = self.nav.palette.take_if(|p| matches!(p.pick, Pick::Library(_))) else { return false };
        if let (Pick::Library(lib), Some(&id)) = (p.pick, p.matches.get(p.sel)) {
            self.library_row(lib, &p.titles[id], true);
        }
        true
    }

    pub(super) fn palette_key(&mut self, key: Key, m: Mods, now: Instant) -> bool {
        if self.capture_key(key, m, now) {
            return true;
        }
        if key == Key::Delete && !m.shift && self.remove_palette_item() {
            self.layout();
            return true;
        }
        if key == Key::F(2) && m == Mods::default() {
            if let Some(sel) = self.nav.palette.as_ref().filter(|p| p.commands.is_some()).map(|p| p.sel) {
                self.palette_shortcuts(sel);
                return true;
            }
        }
        if self.go_key(key, m, now) {
            return true;
        }
        let closes = self.settings.keymap.runs(key, m, "palette.show");
        let mut changed_go = false;
        let Some(p) = &mut self.nav.palette else { return false };
        let page = p.page as isize;
        match key {
            Key::Escape => self.close_palette(),
            Key::Enter => {
                let sel = p.sel;
                self.run_palette_item(sel, now);
            }
            Key::Up => p.select(p.sel as isize - 1),
            Key::Down => p.select(p.sel as isize + 1),
            Key::PageUp => p.select((p.sel as isize - page).max(0)),
            Key::PageDown => p.select((p.sel as isize + page).min(p.matches.len() as isize - 1)),
            _ => match p.field.key(key, m) {
                FieldKey::Edited { changed, action } => {
                    if changed {
                        p.refresh();
                        changed_go = p.go.is_some();
                    }
                    match action {
                        EditAction::Copy(s) => self.effects.push(Effect::SetClipboard(s)),
                        EditAction::Paste => self.effects.push(Effect::Paste),
                        _ => {}
                    }
                }
                FieldKey::Ignored if closes => self.close_palette(),
                FieldKey::Ignored => {}
            },
        }
        if changed_go {
            self.go_refresh();
        }
        self.update_palette_shell();
        self.layout();
        true
    }

    pub(super) fn palette_insert(&mut self, s: &str) -> bool {
        let Some(p) = &mut self.nav.palette else { return false };
        if matches!(p.pick, Pick::Setting(SettingPick::Capture { .. })) {
            return true;
        }
        p.field.insert(s);
        p.refresh();
        if p.go.is_some() {
            self.go_refresh();
        }
        self.update_palette_shell();
        self.layout();
        true
    }

    pub(super) fn palette_field(&self) -> Option<Rect> {
        self.nav.palette.as_ref().map(|p| p.field_rect)
    }

    pub(super) fn palette_accessibility(&self, t: &mut Tree, targets: &mut Vec<(u64, Hit)>) -> Option<usize> {
        let p = self.nav.palette.as_ref().filter(|p| !self.search.active && p.field_rect.w > 0.0)?;
        if p.pick == Pick::GoTo {
            let field = t.add(0, ADDRESS_EDIT, Role::Edit, S::A11yRegionAddress.t(), p.field_rect);
            t.nodes[field].value = crate::redact::passwords(p.field.text()).into_owned();
            return Some(field);
        }

        let c = p.commands.as_ref()?;
        let dialog = t.add(0, PALETTE_DIALOG, Role::Dialog, S::ActionsPaletteShow.t(), p.rect);
        let field = t.add(dialog, COMMAND_QUERY, Role::Edit, p.pick.placeholder(), p.field_rect);
        t.nodes[field].value = crate::redact::passwords(p.field.text()).into_owned();
        let list = t.add(dialog, COMMAND_RESULTS, Role::List, S::ActionsPaletteShow.t(), p.list);
        for row in p.first..p.first + p.rows.len() {
            let Some((id, line, bounds)) = p.accessible_command(row) else { continue };
            let (role, name, help, enabled) = match line {
                Line::Header(group) => (Role::Button, group.title().t(), "", true),
                Line::Item(k, ..) => (Role::ListItem, p.titles[*k].as_str(), c.shown[*k], c.live[*k]),
                Line::Shell(_, label) => (Role::ListItem, label.as_str(), "", true),
            };
            let item = t.add(list, id, role, name, bounds);
            t.nodes[item].help = help.to_owned();
            t.nodes[item].enabled = enabled;
            t.nodes[item].selected = row == p.sel;
            targets.push((id, Hit::PaletteRow(row)));
        }
        Some(field)
    }

    pub(super) fn palette_has_accessible_command(&self, row: usize, id: u64) -> bool {
        !self.search.active && !self.dialogs.modal() && self.nav.palette.as_ref().and_then(|p| p.accessible_command(row)).is_some_and(|(current, _, _)| current == id)
    }

    pub(super) fn palette_click(&mut self, x: f32, clicks: u8, extend: bool) {
        if let Some(p) = &mut self.nav.palette {
            p.field.click(x, clicks, extend);
        }
    }

    pub(super) fn palette_wheel(&mut self, dy: f32) {
        if let Some(p) = &mut self.nav.palette {
            let (max, unit) = (p.max_scroll(), p.unit());
            p.scroll.by(-dy * 3.0 * unit, max);
            self.hover = Hit::PaletteBox;
            self.dirty = true;
        }
    }

    pub(super) fn palette_step(&mut self, down: bool) {
        if let Some(p) = &mut self.nav.palette {
            let (max, unit) = (p.max_scroll(), p.unit());
            p.scroll.by(if down { unit } else { -unit }, max);
            self.dirty = true;
        }
    }

    pub(super) fn layout_palette(&mut self) {
        let (w, h, sc) = (self.size.0, self.size.1, self.scale);
        let s = |v: f32| (v * sc).round();
        let left = self.tabs.panels.left;
        let anchor = match self.nav.palette.as_ref().map(|p| &p.pick) {
            Some(Pick::Crumb(i)) => self.crumb_rect(*i),
            Some(Pick::Tabs) => Some(self.tab_list_anchor()),
            _ => None,
        };
        let tabs = self.nav.palette.as_ref().is_some_and(|p| p.pick == Pick::Tabs);
        let notes = self.nav.palette.as_ref().map_or(0.0, |p| App::note_lines(&p.pick) as f32 * self.note_h());
        let Some(p) = &mut self.nav.palette else { return };
        let row_h = p.unit();
        let area = (w - left).max(s(200.0));
        let unit = s(row_h);
        let hint_h = if anchor.is_some() && !tabs { 0.0 } else { s(HINT_H) };
        let fixed = s(8.0) + s(FIELD_H) + s(6.0) + notes + hint_h;
        let (x, y, pw) = match anchor {
            Some(a) => {
                let pw = a.w.max(s(if tabs { TABS_W } else { CRUMB_W })).min(w - 2.0 * s(EDGE));
                let ax = if tabs { a.right() - pw } else { a.x };
                (ax.min(w - s(EDGE) - pw).max(s(EDGE)), (a.bottom() + s(4.0)).min((h - s(EDGE) - fixed - unit).max(s(EDGE))), pw)
            }
            None => {
                let pw = (w / 2.0).round().max(s(if p.go.is_some() { GO_W } else { MIN_W })).min(area - 2.0 * s(EDGE)).max(s(120.0));
                ((left + (area - pw) / 2.0).round().min(w - pw).max(0.0), popup_top(sc, h, fixed + unit), pw)
            }
        };
        let extra = if p.commands.is_some() { s(FIELD_H) + s(4.0) } else { 0.0 };
        let lead = if matches!(&p.go, Some(g) if g.crumb.is_none()) { 3.0 * s(FIELD_H) + s(9.0) } else { 0.0 };
        if let Some(g) = &mut p.go {
            g.buttons = std::array::from_fn(|k| if lead > 0.0 { Rect::new(x + pw - s(8.0) - s(FIELD_H) - lead + k as f32 * s(FIELD_H), y + s(8.0), s(FIELD_H), s(FIELD_H)) } else { Rect::default() });
        }
        p.field_rect = Rect::new(x + s(8.0), y + s(8.0), pw - s(16.0) - s(FIELD_H) - s(4.0) - extra - lead, s(FIELD_H));
        p.describe = if extra > 0.0 { Rect::new(p.field_rect.right() + s(4.0), p.field_rect.y, s(FIELD_H), s(FIELD_H)) } else { Rect::default() };
        p.close = Rect::new(p.field_rect.right() + s(4.0) + extra + lead, p.field_rect.y, s(FIELD_H), s(FIELD_H));
        let top = p.field_rect.bottom() + s(6.0) + notes;
        let room = (h - s(EDGE) - hint_h - top).max(unit);
        p.page = ((room / unit).floor() as usize).max(1);
        let max = p.max_scroll();
        p.scroll.clamp(max);
        let n = p.matches.len();
        let shown = n.clamp(1, p.page);
        let list = Rect::new(x, top, pw, shown as f32 * unit);
        let scrolls = n > p.page;
        let bar = if scrolls { s(SCROLL_W) + s(4.0) } else { 0.0 };
        p.rows.clear();
        let at = p.scroll.pos / row_h;
        p.first = at.floor() as usize;
        p.shift = ((at - at.floor()) * unit).round();
        for k in p.first..n.min(p.first + p.page + 1) {
            p.rows.push(Rect::new(x + s(6.0), top + (k - p.first) as f32 * unit - p.shift, pw - s(12.0) - bar, unit));
        }
        p.list = list;
        let sw = s(SCROLL_W);
        let tx = list.right() - s(4.0) - sw;
        (p.arrows, p.track) = if scrolls { ([Rect::new(tx, list.y, sw, sw), Rect::new(tx, list.bottom() - sw, sw, sw)], Rect::new(tx, list.y + sw, sw, (list.h - 2.0 * sw).max(0.0))) } else { ([Rect::default(); 2], Rect::default()) };
        p.hints = Rect::new(x, list.bottom(), pw, hint_h.max(s(6.0)));
        p.rect = Rect::new(x, y, pw, p.hints.bottom() - y);
    }

    pub(super) fn palette_button(&self, h: Hit) -> Option<Rect> {
        let p = self.nav.palette.as_ref()?;
        match h {
            Hit::PaletteClose => Some(p.close),
            Hit::PaletteDescribe => Some(p.describe).filter(|r| r.w > 0.0),
            Hit::PaletteScroll(down) => Some(p.arrows[usize::from(down)]),
            Hit::PaletteKeys(i) => p.rows.get(i.checked_sub(p.first)?).map(|&r| keys_chip(r, self.scale)),
            Hit::GoButton(k) => p.go.as_ref().map(|g| g.buttons[k]),
            _ => None,
        }
    }

    pub(super) fn palette_hit(&self, x: f32, y: f32) -> Option<Hit> {
        let p = self.nav.palette.as_ref()?;
        if self.in_title(y) {
            return None;
        }
        if !p.rect.contains(x, y) {
            return Some(Hit::PaletteOutside);
        }
        if p.field_rect.contains(x, y) {
            return Some(Hit::PaletteField);
        }
        if p.close.contains(x, y) {
            return Some(Hit::PaletteClose);
        }
        if p.describe.contains(x, y) {
            return Some(Hit::PaletteDescribe);
        }
        if let Some(k) = p.go.as_ref().and_then(|g| g.buttons.iter().position(|r| r.contains(x, y))) {
            return Some(Hit::GoButton(k));
        }
        if let Some(k) = p.arrows.iter().position(|r| r.contains(x, y)) {
            return Some(Hit::PaletteScroll(k == 1));
        }
        if p.track.contains(x, y) {
            return Some(Hit::PaletteBox);
        }
        let row = p.rows.iter().position(|r| r.contains(x, y) && p.list.contains(x, y));
        Some(match row {
            Some(i) if p.rebinds(p.first + i).is_some() && keys_chip(p.rows[i], self.scale).contains(x, y) => Hit::PaletteKeys(p.first + i),
            Some(i) => Hit::PaletteRow(p.first + i),
            None => Hit::PaletteBox,
        })
    }

    pub(super) fn draw_palette<B: TextBackend>(&mut self, g: &mut Gfx<B>, t: &Theme) {
        let (font, small, icons) = (self.ui_font(13.0), self.ui_font(12.0), self.icon_font(11.0));
        let (s3, s4, s6, s12, s16, sc) = (self.s(3.0), self.s(4.0), self.s(6.0), self.s(12.0), self.s(16.0), self.scale);
        let (close_font, arrow_font) = (self.icon_font(9.0), self.icon_font(8.0));
        let (active, hover, now) = (self.active, self.hover, self.last_frame.unwrap_or_else(Instant::now));
        let from = g.dl.instances.len();
        let placeholder = self.nav.palette.as_ref().and_then(|p| p.go.as_ref().map(|_| self.go_placeholder(p)));
        let Some(mut p) = self.nav.palette.take() else { return };
        let mut requests = Vec::new();
        let opened = *p.opened.get_or_insert(now);
        let r = p.rect;
        let mut w = Paint::new(g, t, sc);
        w.frame(r);
        let fr = p.field_rect;
        w.field(fr, true);
        let lead_rect = Rect::new(fr.x, fr.y, fr.h, fr.h);
        let (lead, lead_ink) = match self.go_field_icon(&p) {
            Some(icon) => (if self.system_icon(w.g, icon, lead_rect, s16, 0xFF, &mut requests) { "" } else { super::G_FOLDER }, t.accent),
            None => (G_SEARCH, t.text_dim),
        };
        w.centered(lead_rect, lead, icons, lead_ink);
        let inner = Rect::new(fr.x + fr.h, fr.y, fr.w - fr.h - s12, fr.h);
        p.field.draw(w.g, t, inner, font, active, placeholder.as_deref().or(p.placeholder.as_deref()).unwrap_or(p.pick.placeholder()), sc, Some(&self.preedit));
        w.icon_button(p.close, G_CLOSE, close_font, Button::of(hover == Hit::PaletteClose, false, true), t.text_dim);
        if let Some(c) = &p.commands {
            w.toggle_button(p.describe, G_DESCRIBE, icons, c.descriptions, self.lit(Hit::PaletteDescribe));
        }
        if p.go.is_some() {
            self.draw_go_buttons(w.g, t, &p, icons);
        }
        let notes = App::note_lines(&p.pick) as f32 * self.note_h();
        if notes > 0.0 {
            self.draw_notes(w.g, t, &p, Rect::new(r.x, p.list.y - notes, r.w, notes));
        }
        w.g.dl.set_clip(Some(p.list));
        if p.go.is_some() {
            self.draw_go_rows(w.g, t, &p, font, small, self.icon_font(14.0), &mut requests);
        }
        let mut turns = p.commands.as_mut().map(|c| std::mem::take(&mut c.turns)).unwrap_or_default();
        let (animate, mut turning) = (self.animations, false);
        for (k, &row) in p.rows.iter().enumerate() {
            let i = p.first + k;
            let Some(c) = &p.commands else { break };
            let selected = i == p.sel;
            let hot = selected || hover == Hit::PaletteRow(i);
            match &c.lines[p.matches[i]] {
                Line::Header(g) => {
                    let head = Rect::new(row.x, row.y + (row.h - s4 * 7.0).max(0.0) / 2.0, row.w, row.h.min(s4 * 7.0));
                    if hot {
                        w.g.dl.round_rect(head, t.accent_fill, s4);
                    }
                    let ink = if hot { ink_on(t.accent_fill) } else { t.text };
                    w.centered(Rect::new(head.x + s6, head.y, s16 + s6, head.h), g.icon(), icons, ink);
                    let y = baseline(w.g, head, font);
                    w.g.text(head.x + s16 + 2.0 * s12, y, g.title().t(), font, ink, head.w);
                    let to = if c.collapsed.contains(g) { 0.0 } else { 90.0 };
                    let k = match turns.iter().position(|(x, _)| x == g) {
                        Some(k) => k,
                        None => {
                            turns.push((*g, super::widgets::Tween::at(to)));
                            turns.len() - 1
                        }
                    };
                    turning |= turns[k].1.aim(to, animate, now, super::address::TURN);
                    let cr = Rect::new(head.right() - s12 - s16, head.y, s16, head.h);
                    w.g.dl.chevron((cr.x + cr.w / 2.0, cr.y + cr.h / 2.0), s4 * 2.0, turns[k].1.value(now, super::address::TURN), (sc * 1.25).round().max(1.0), ink);
                }
                Line::Shell(_, label) => {
                    if hot {
                        w.g.dl.round_rect(row, t.accent_fill, s4);
                    }
                    let ink = if hot { ink_on(t.accent_fill) } else { t.text };
                    let y = baseline(w.g, row, font);
                    w.g.text(row.x + s12, y, label, font, ink, (row.w - 2.0 * s12).max(0.0));
                }
                Line::Item(n, title_marks, desc_marks) => {
                    let live = c.live[*n];
                    if selected {
                        w.g.dl.round_rect(row, t.accent_fill, s4);
                    } else if hover == Hit::PaletteRow(i) {
                        w.g.dl.round_rect(row, t.hover, s4);
                    }
                    let gray = t.text_dim.alpha(0x90);
                    let (ink, dim, mark) = match (selected, live) {
                        (true, _) => {
                            let on = ink_on(t.accent_fill);
                            let quiet = if title_marks.is_empty() && desc_marks.is_empty() { on } else { on.alpha(0xA0) };
                            (quiet, quiet, on)
                        }
                        (false, true) => (t.text, t.text_dim, t.accent),
                        (false, false) => (gray, gray, t.accent.alpha(0x90)),
                    };
                    let rebind = ACTIONS[p.ids[*n]].rebindable();
                    let chip = keys_chip(row, sc);
                    let caps_right = if rebind { chip.x - s6 } else { row.right() - s12 };
                    let across = caps_right - row.x - 2.0 * s12;
                    let caps = caps_beside(&mut w, &c.caps[*n], &p.titles[*n], across, (font, small));
                    let caps_w = w.keycaps_w(caps, small);
                    let room = across - caps_w;
                    let line = if c.descriptions { Rect::new(row.x, row.y + s3, row.w, row.h / 2.0 - s3) } else { row };
                    let y = baseline(w.g, line, font);
                    w.marked((row.x + s12, y), &p.titles[*n], title_marks, font, (ink, mark), room);
                    if c.descriptions {
                        let below = Rect::new(row.x, row.y + row.h / 2.0, row.w, row.h / 2.0 - s3);
                        let y = baseline(w.g, below, small);
                        w.marked((row.x + s12, y), c.shown[*n], desc_marks, small, (dim, mark), room);
                    }
                    w.keycaps_lit(caps_right - caps_w, row.y + row.h / 2.0, caps, small, live);
                    if rebind && (selected || hover == Hit::PaletteRow(i) || hover == Hit::PaletteKeys(i)) {
                        w.icon_button(chip, G_SHORTCUTS, icons, Button::of(hover == Hit::PaletteKeys(i), false, true), if selected { ink } else { t.text_dim });
                    }
                }
            }
        }
        for (k, &row) in p.rows.iter().enumerate().filter(|_| p.commands.is_none() && p.go.is_none()) {
            let i = p.first + k;
            let selected = i == p.sel;
            if selected {
                w.g.dl.round_rect(row, t.accent_fill, s4);
            } else if hover == Hit::PaletteRow(i) {
                w.g.dl.round_rect(row, t.hover, s4);
            }
            let (ink, dim, mark) = if selected { (ink_on(t.accent_fill), ink_on(t.accent_fill), ink_on(t.accent_fill)) } else { (t.text, t.text_dim, t.accent) };
            if p.pick == Pick::Tabs {
                let id = p.matches[i];
                let closed = self.tab_row_closed(id);
                let fade = |c: crate::render::Color| if closed && !selected { c.alpha(0x90) } else { c };
                let glyph = self.tab_row_glyph(id);
                w.centered(Rect::new(row.x + s6, row.y, s16 * 2.0, row.h), glyph, self.icon_font(18.0), fade(if selected { ink } else { t.accent }));
                let x0 = row.x + s16 * 2.0 + s12;
                let top = Rect::new(row.x, row.y + s3, row.w, row.h / 2.0 - s3);
                let y = baseline(w.g, top, font);
                w.marked((x0, y), &p.titles[id], &p.marks[i], font, (fade(ink), mark), row.right() - x0 - s12);
                let below = Rect::new(row.x, row.y + row.h / 2.0, row.w, row.h / 2.0 - s3);
                let y = baseline(w.g, below, small);
                w.g.text(x0, y, &p.descs[id], small, fade(dim), row.right() - x0 - s12);
                continue;
            }
            let y = baseline(w.g, row, font);
            let keys = &p.keys[p.matches[i]];
            let kw = if keys.is_empty() { 0.0 } else { w.g.measure(keys, small) };
            w.g.text(row.right() - s12 - kw, y, keys, small, dim, f32::INFINITY);
            let swatch = p.descs.get(p.matches[i]).and_then(|v| self.editor_swatch(&p.pick, v));
            let lead = swatch.map_or(0.0, |c| self.paint_swatch(w.g, t, Rect::new(row.x + s12, row.y, 0.0, row.h), c));
            w.marked((row.x + s12 + lead, y), &p.titles[p.matches[i]], &p.marks[i], font, (ink, mark), row.w - 3.0 * s12 - kw - lead);
        }
        w.g.dl.set_clip(None);
        if let Some(c) = p.commands.as_mut() {
            c.turns = turns;
        }
        self.motion |= turning;
        if p.matches.is_empty() {
            let row = Rect::new(r.x + s12, p.list.y, r.w - 2.0 * s12, p.list.h);
            let y = baseline(w.g, row, font);
            w.g.text(row.x + s6, y, p.pick.empty(), font, t.text_dim, row.w);
        }
        if p.track.h > 0.0 {
            let tr = p.track;
            let total = p.matches.len().max(1) as f32;
            let th = (tr.h * p.page as f32 / total).max(s16).min(tr.h);
            let frac = if p.max_scroll() > 0.0 { p.scroll.pos / p.max_scroll() } else { 0.0 };
            w.g.dl.round_rect(Rect::new(tr.x + s3, tr.y + (tr.h - th) * frac, tr.w - s6, th), if matches!(hover, Hit::PaletteBox) { t.scrollbar_hover } else { t.scrollbar }, s3);
            for (k, glyph) in [G_SORT_UP, G_SORT_DOWN].into_iter().enumerate() {
                w.icon_button(p.arrows[k], glyph, arrow_font, Button::of(hover == Hit::PaletteScroll(k == 1), false, true), t.text_dim);
            }
        }
        let hints = p.hints;
        let crumb = matches!(p.pick, Pick::Crumb(_));
        if !crumb {
            w.separator(hints.x + s12, hints.y, hints.w - 2.0 * s12);
            let keys = [S::WidgetsKeyUp.t(), S::WidgetsKeyDown.t()];
            if p.go.is_some() {
                w.hints_within(
                    hints,
                    &[
                        (&keys, S::WidgetsHintNavigate.t()),
                        (&[S::WidgetsKeyEnter.t()], S::WidgetsHintUse.t()),
                        (&[S::WidgetsKeyTab.t()], S::WidgetsHintExpand.t()),
                        (&[S::WidgetsKeyCtrlEnter.t()], S::WidgetsHintOpenInPanel.t()),
                        (&[S::WidgetsKeyEscape.t()], S::WidgetsHintDismiss.t()),
                    ],
                    small,
                );
            } else {
                let (enter, f2, escape) = ([S::WidgetsKeyEnter.t()], [S::WidgetsKeyF2.t()], [S::WidgetsKeyEscape.t()]);
                let base: [(&[&str], &str); 3] = [(&keys, S::WidgetsHintNavigate.t()), (&enter, S::WidgetsHintUse.t()), (&escape, S::WidgetsHintDismiss.t())];
                let rebind: [(&[&str], &str); 4] = [base[0], base[1], (&f2, S::WidgetsHintRebind.t()), base[2]];
                let items: &[(&[&str], &str)] = if p.commands.is_some() { &rebind } else { &base };
                w.hints_within(hints, items, small);
            }
        }
        self.nav.palette = Some(p);
        self.request_icons(requests);
        self.keep_ghost(g, Ghost::Palette, from, (r.x + r.w / 2.0, r.y));
        self.pop(g, from, opened, (r.x + r.w / 2.0, r.y));
    }
}

fn caps_beside<'a, B: TextBackend>(w: &mut Paint<B>, caps: &'a [String], title: &str, across: f32, (font, small): (FontStyle, FontStyle)) -> &'a [String] {
    let title_w = w.g.measure(title, font).min(across * TITLE_SHARE);
    let shown = (1..=caps.len()).rev().find(|&k| across - w.keycaps_w(&caps[..k], small) >= title_w).unwrap_or(0);
    &caps[..shown]
}

#[cfg(test)]
#[path = "../../test/ui/palette.rs"]
mod tests;
