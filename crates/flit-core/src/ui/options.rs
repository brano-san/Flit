use super::actions::{Group, ACTIONS};
use super::confirm::Confirmed;
use super::context::MenuKind;
use super::menu::{Cmd, Mark};
use super::palette::{Palette, Pick};
use super::panels::PanelsSession;
use super::sidebar::KnownFolder;
use super::{App, Effect, Hit, LayoutCmd, MenuOwner, Route, SettingsCmd, WindowSession};
use crate::i18n::{P, S};
use crate::location::Location;
use crate::open::OpenTarget;
use crate::render::Rect;
use crate::theme::Mode;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub const SPACING_DEFAULT: u8 = 40;
pub const SPACING_STEP: i32 = 10;
pub const OPACITY_DEFAULT: u8 = 60;
pub const INSPECTOR_FONT: &str = "Consolas";
pub const INSPECTOR_SIZE: (i64, i64, i64) = (6, 10, 32);
const MAX_LAYOUT_NAME: usize = 64;
const SHOWN_CLOSED: usize = 4;
pub const CONFIG_DEFAULTS: &str = "settings.default.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLayout {
    pub tabs: Vec<Location>,
    pub cur: usize,
    pub panels: Option<PanelsSession>,
    pub quick_access: bool,
    pub quick_width: f32,
}

impl SavedLayout {
    pub fn session(&self) -> WindowSession {
        WindowSession { tabs: self.tabs.clone(), cur: self.cur, trails: Vec::new(), panels: self.panels.clone() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CharKey {
    #[default]
    Filter,
    Select,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorAt {
    #[default]
    Auto,
    Right,
    Below,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewTabShow {
    #[default]
    Current,
    Root,
    Home,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recents {
    #[default]
    Persistent,
    Session,
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Thumbs {
    #[default]
    Local,
    Always,
    Never,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyPathQuotes {
    System,
    Always,
    Never,
}

pub struct Opts {
    pub spacing: u8,
    pub alternating: bool,
    pub inactive_opacity: u8,
    pub compact_paths: bool,
    pub(super) copy_path_quotes: CopyPathQuotes,
    pub breadcrumbs: bool,
    pub recents: Recents,
    pub thumbs: Thumbs,
    pub sizes_ssd: bool,
    pub sizes_hdd: bool,
    pub sizes_network: bool,
    pub act_on_press: bool,
    pub scroll_beyond: bool,
    pub reverse_scroll: bool,
    pub char_key: CharKey,
    pub inspector_at: InspectorAt,
    pub inspector_source: bool,
    pub new_tab: NewTabShow,
    pub inspector_font: String,
    pub inspector_size: u8,
    pub svg_background: crate::preview::SvgBackground,
    pub(super) view_rules: super::view_rules::ViewRules,
    pub scheme: Mode,
    pub layouts: Vec<String>,
    pub pins: [Vec<String>; 3],
    pub menu: super::menu_editor::MenuPrefs,
    pub user_menu: Vec<super::user_menu::UserEntry>,
    pub tab_rows: Vec<TabRow>,
    pub describe: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabRow {
    Open(usize),
    Closed(usize),
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            spacing: SPACING_DEFAULT,
            alternating: true,
            inactive_opacity: OPACITY_DEFAULT,
            compact_paths: true,
            copy_path_quotes: CopyPathQuotes::System,
            breadcrumbs: true,
            recents: Recents::Persistent,
            thumbs: Thumbs::Local,
            sizes_ssd: true,
            sizes_hdd: false,
            sizes_network: false,
            act_on_press: true,
            scroll_beyond: true,
            reverse_scroll: false,
            char_key: CharKey::Filter,
            inspector_at: InspectorAt::Auto,
            inspector_source: false,
            new_tab: NewTabShow::Current,
            inspector_font: INSPECTOR_FONT.to_owned(),
            svg_background: crate::preview::SvgBackground::default(),
            view_rules: super::view_rules::ViewRules::default(),
            inspector_size: INSPECTOR_SIZE.1 as u8,
            scheme: Mode::Dark,
            layouts: Vec::new(),
            pins: Default::default(),
            menu: Default::default(),
            user_menu: Vec::new(),
            tab_rows: Vec::new(),
            describe: true,
        }
    }
}

pub fn remote(loc: &Location) -> bool {
    matches!(loc.path().kind(), crate::path::PathKind::Unc)
}

pub fn mono_px(points: u8) -> f32 {
    f32::from(points) * 1.25
}

pub fn spacing_factor(spacing: u8) -> f32 {
    0.8 + spacing.min(100) as f32 / 200.0
}

pub fn clean_layout_name(name: &str) -> Option<String> {
    let name: String = name.trim().chars().filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c)).take(MAX_LAYOUT_NAME).collect();
    let name = name.trim().trim_end_matches('.').to_owned();
    (!name.is_empty()).then_some(name)
}

pub fn closed_ago(elapsed: Duration) -> String {
    let m = elapsed.as_secs() / 60;
    match m {
        0 => S::MenusClosedNow.t().to_owned(),
        1..=59 => crate::trn!(P::MenusClosedMinutes, m),
        _ => crate::trn!(P::MenusClosedHours, m / 60),
    }
}

impl App {
    pub(super) fn open_main_menu(&mut self) {
        let r = self.tabs.panels.menu;
        let menu = self.collect(|a, m| {
            let title = |id: &str| ACTIONS.iter().find(|x| x.id == id).map_or("", |x| x.title.t());
            m.action("goto.open", title("goto.open"));
            m.action("palette.show", title("palette.show"));
            m.separator();
            m.entry(Cmd::Action("layout.load"), title("layout.load"), String::new(), Mark::None, false, a.settings.opts.layouts.is_empty());
            m.action("layout.save", title("layout.save"));
            m.action("options.open", title("options.open"));
            m.action("app.check_updates", title("app.check_updates"));
            m.separator();
            m.action("tab.duplicate_window", S::MenuNewWindow.t());
            if a.tabs.items.len() > 1 {
                m.action("tab.move_to_window", S::MenuMoveTabToWindow.t());
            }
            m.action("window.compact", S::MenuMiniWindow.t());
            m.action("window.fullscreen", S::MenuFullScreen.t());
        });
        self.button_menu(Hit::Menu, r.x, r.bottom(), menu);
    }

    pub(super) fn quick_checked(&self, id: &str) -> Option<(bool, S)> {
        let t = self.tab();
        Some(match id {
            "subfolders.toggle" => (t.deep(), S::MenuIncludeSubfolders),
            "inspector.toggle" => (self.preview.state.visible, S::MenuShowInspector),
            "view.extensions" => (self.prefs.show_extensions, S::MenuShowExtensions),
            "view.hidden" => (t.view_spec.show_hidden, S::MenuShowHidden),
            "view.system" => (self.prefs.show_system, S::MenuShowSystem),
            _ => return None,
        })
    }

    pub(super) fn panel_menu_at(&mut self, x: f32, y: f32, right: Option<f32>) {
        let menu = self.collect(|a, m| {
            let mut last = None;
            for act in ACTIONS.iter().filter(|x| x.group == Group::Quick && (x.id != "subfolders.toggle" || a.available(x.id))) {
                let check = a.quick_checked(act.id);
                let section = match act.id {
                    "subfolders.toggle" => 0,
                    "inspector.toggle" => 1,
                    "panel.split_right" | "panel.split_bottom" => 2,
                    "tab.new" | "tab.close" => 3,
                    "options.open" | "folder.explorer" | "app.terminal" => 4,
                    _ => 5,
                };
                if last.is_some_and(|l| l != section) {
                    m.separator();
                }
                last = Some(section);
                let keys = m.keys.all_text(act.id);
                match check {
                    Some((on, label)) => m.entry(Cmd::Action(act.id), label.t(), keys, Mark::Check, on, false),
                    None => m.action(act.id, act.title.t()),
                }
            }
        });
        self.flit_menu(x, y, menu);
        self.menu_right = right;
    }

    pub(super) fn panel_quick_menu(&mut self) {
        let r = self.layout.more;
        let right = self.layout.title.right().max(r.right());
        self.panel_menu_at(r.x, r.bottom(), Some(right.min(self.panel_right())));
        (self.menu_owner, self.menu_panel) = (Some(MenuOwner::Button(Hit::PanelMenu)), self.tabs.panels.here);
    }

    fn panel_right(&self) -> f32 {
        self.layout.list.right().max(self.layout.track.right()).max(self.layout.more.right())
    }

    pub(super) fn quick_commands(&mut self) {
        match self.details.middle_at.take() {
            Some((x, y)) => self.panel_menu_at(x, y, None),
            None => self.panel_quick_menu(),
        }
    }

    pub(super) fn selection_kind(&self) -> MenuKind {
        let t = self.tab();
        let all_dirs = t.view.as_ref().is_some_and(|v| v.selected_count() > 0 && v.selected().all(|i| v.listing().entries[i as usize].is_dir()));
        if all_dirs {
            MenuKind::Folder
        } else {
            MenuKind::File
        }
    }

    pub(super) fn ask_pin(&mut self, key: String, pin: bool, anchor: Rect, now: Instant) {
        let Some(kind) = self.own_menu_kind() else { return };
        let text = if pin { (S::MenusPinQuestion.t(), S::MenusPinYes.t()) } else { (S::MenusUnpinQuestion.t(), S::MenusUnpinYes.t()) };
        self.ask(anchor, text, false, Confirmed::Pin(kind, key, pin), now);
    }

    pub(super) fn set_pin(&mut self, kind: MenuKind, key: String, pin: bool) {
        let Some(k) = kind.pins() else { return };
        let list = &mut self.settings.opts.pins[k];
        list.retain(|p| *p != key);
        if pin {
            list.insert(0, key);
        }
        let pins = list.clone();
        if let Some(c) = self.context_menu_mut().filter(|c| c.kind == kind) {
            c.set_pins(pins);
        }
        self.dirty = true;
    }

    pub(super) fn step_spacing(&mut self, d: i32) {
        self.set_spacing((self.settings.opts.spacing as i32 + d).clamp(0, 100) as u8);
    }

    pub(super) fn set_spacing(&mut self, v: u8) {
        self.settings.opts.spacing = v.min(100);
        self.layout();
        self.dirty = true;
    }

    pub(super) fn create_config(&mut self) {
        let Some(dir) = self.about.file.as_ref().and_then(|f| f.parent()) else { return self.status(S::SettingsPageStatusNoFile.t()) };
        let path = dir.join(CONFIG_DEFAULTS.as_bytes());
        let text = super::settings::render(super::settings::defaults(), &serde_json::Map::new(), None);
        self.status(crate::tr!(S::MenusConfigCreated, path = path.display()));
        self.effects.push(Effect::Settings(SettingsCmd::Export { path, text, replace: true }));
    }

    pub(super) fn new_tab_location(&self) -> Location {
        match self.settings.opts.new_tab {
            NewTabShow::Current => self.current_location().clone(),
            NewTabShow::Root => Location::home_page(),
            NewTabShow::Home => self.known_folder(KnownFolder::Home).unwrap_or_else(Location::home_page),
        }
    }

    pub(super) fn open_new_tab(&mut self, now: Instant) {
        let folder = self.new_tab_location();
        self.dispatch(vec![Route { folder, select: None }], OpenTarget::NewTab, now);
    }

    pub(super) fn open_tab_search(&mut self) {
        let now = self.last_frame.unwrap_or_else(Instant::now);
        let mut items = Vec::new();
        let mut descs = Vec::new();
        let mut rows = Vec::new();
        for (i, t) in self.tabs.items.iter().enumerate() {
            items.push((t.title(), String::new()));
            descs.push(super::tabbar::full_name(t));
            rows.push(TabRow::Open(i));
        }
        for (k, c) in self.tabs.closed.iter().enumerate().rev().take(SHOWN_CLOSED) {
            let loc = c.location();
            let name = crate::name::display(loc.file_name()).into_owned();
            let title = if name.is_empty() { loc.display().into_owned() } else { name };
            let desc = format!("{} \u{2022} {}", loc.display(), closed_ago(now.saturating_duration_since(c.at)));
            items.push((title, String::new()));
            descs.push(desc);
            rows.push(TabRow::Closed(k));
        }
        let n = items.len();
        let mut p = Palette::new(Pick::Tabs, items, "");
        p.set_descs(descs);
        p.placeholder = Some(crate::trn!(P::MenusSearchTabs, n));
        let cur = self.tabs.cur;
        self.settings.opts.tab_rows = rows;
        p.select_row(cur);
        self.open_pick(p);
    }

    pub(super) fn tab_list_anchor(&self) -> Rect {
        let a = self.layout.actions;
        if a.w > 0.0 {
            a
        } else {
            Rect::new(self.layout.title.right() - 1.0, self.layout.title.y, 1.0, self.layout.title.h)
        }
    }

    pub(super) fn tab_row_glyph(&self, row: usize) -> &'static str {
        match self.settings.opts.tab_rows.get(row) {
            Some(TabRow::Open(i)) => self.tabs.items.get(*i).map_or(super::G_FOLDER, |t| super::tabbar::tab_glyph(t.location())),
            Some(TabRow::Closed(k)) => self.tabs.closed.get(*k).map_or(super::G_FOLDER, |c| super::tabbar::tab_glyph(c.location())),
            None => super::G_FOLDER,
        }
    }

    pub(super) fn tab_row_closed(&self, row: usize) -> bool {
        matches!(self.settings.opts.tab_rows.get(row), Some(TabRow::Closed(_)))
    }

    pub(super) fn choose_tab_row(&mut self, row: usize, now: Instant) {
        match self.settings.opts.tab_rows.get(row).cloned() {
            Some(TabRow::Open(i)) => self.select_tab(i),
            Some(TabRow::Closed(k)) => self.reopen_closed(k, now),
            None => {}
        }
    }

    pub(super) fn ask_save_layout(&mut self) {
        self.open_pick(Palette::new(Pick::SaveLayout, Vec::new(), ""));
    }

    pub(super) fn ask_load_layout(&mut self) {
        if self.settings.opts.layouts.is_empty() {
            return self.status(S::MenusNoLayouts.t());
        }
        self.open_layout_picker("");
    }

    fn open_layout_picker(&mut self, query: &str) {
        let items = self.settings.opts.layouts.iter().map(|n| (n.clone(), String::new())).collect();
        self.open_pick(Palette::new(Pick::LoadLayout, items, query));
    }

    pub fn saved_layout(&self) -> SavedLayout {
        let s = self.session();
        SavedLayout { tabs: s.tabs, cur: s.cur, panels: s.panels, quick_access: self.nav.sidebar.state.sidebar, quick_width: self.nav.sidebar.state.sidebar_w }
    }

    pub(super) fn save_layout(&mut self, name: &str) {
        let Some(name) = clean_layout_name(name) else { return self.status_error(S::MenusBadLayoutName.t()) };
        let layout = self.saved_layout();
        self.effects.push(Effect::Layout(LayoutCmd::Save(name, Box::new(layout))));
    }

    pub(super) fn load_layout(&mut self, name: &str) {
        self.effects.push(Effect::Layout(LayoutCmd::Load(name.to_owned())));
    }

    pub(super) fn delete_layout(&mut self, name: &str) {
        self.effects.push(Effect::Layout(LayoutCmd::Delete(name.to_owned())));
    }

    pub fn set_layouts(&mut self, names: Vec<String>) {
        if self.settings.opts.layouts != names {
            self.settings.opts.layouts = names;
            if let Some(p) = self.nav.palette.take_if(|p| p.pick == Pick::LoadLayout) {
                if self.settings.opts.layouts.is_empty() {
                    self.layout();
                } else {
                    self.open_layout_picker(p.field.text());
                }
            }
            self.dirty = true;
        }
    }

    pub fn layouts(&self) -> &[String] {
        &self.settings.opts.layouts
    }

    pub fn apply_layout(&mut self, layout: &SavedLayout, now: Instant) {
        if layout.tabs.is_empty() {
            return;
        }
        self.reset_panels(layout, now);
        if self.nav.sidebar.state.sidebar != layout.quick_access {
            self.toggle_sidebar();
        }
        let side = &mut self.nav.sidebar.state;
        if layout.quick_width > 0.0 {
            side.sidebar_w = layout.quick_width;
            *side = std::mem::take(side).sanitized();
        }
        if let Some(p) = &layout.panels {
            self.restore_panels(p);
        }
        self.tabs.strip.rev += 1;
        self.layout();
        self.dirty = true;
    }

    pub(super) fn set_scheme(&mut self, mode: Mode) {
        self.settings.opts.scheme = mode;
        if self.look.mode != Mode::System {
            self.set_theme_mode(mode);
        }
    }

    pub(super) fn set_system_scheme(&mut self, on: bool) {
        self.set_theme_mode(if on { Mode::System } else { self.settings.opts.scheme });
    }

    pub(super) fn thumbs_choice(&self) -> usize {
        match (self.prefs.thumbnails, self.settings.opts.thumbs) {
            (false, _) | (_, Thumbs::Never) => 2,
            (true, Thumbs::Local) => 0,
            (true, Thumbs::Always) => 1,
        }
    }

    pub(super) fn set_thumbs_choice(&mut self, i: usize) {
        self.settings.opts.thumbs = [Thumbs::Local, Thumbs::Always, Thumbs::Never][i.min(2)];
        let on = self.settings.opts.thumbs != Thumbs::Never;
        if self.prefs.thumbnails != on {
            self.set_pref(|p| &mut p.thumbnails, on);
        }
    }

    pub(super) fn set_inspector_font(&mut self, name: String) {
        let name = name.trim();
        self.settings.opts.inspector_font = if name.is_empty() { INSPECTOR_FONT.to_owned() } else { name.to_owned() };
        self.dirty = true;
    }

    pub(super) fn set_inspector_size(&mut self, size: u8) {
        self.settings.opts.inspector_size = size.clamp(INSPECTOR_SIZE.0 as u8, INSPECTOR_SIZE.2 as u8);
        self.dirty = true;
    }

    pub(super) fn set_compact_paths(&mut self, on: bool) {
        self.settings.opts.compact_paths = on;
        self.nav.sidebar.full_paths = !on;
        self.nav.sidebar.rebuild();
        self.dirty = true;
    }

    pub(super) fn network_place(&self, loc: &Location) -> bool {
        let path = loc.path();
        remote(loc) || self.nav.sidebar.places.drives.iter().any(|d| d.remote.is_some() && (path.same(&d.path) || path.is_inside(&d.path)))
    }

    pub(super) fn sizes_allowed(&self, loc: &Location) -> bool {
        if self.nav.sidebar.places.offline_location(loc) {
            return false;
        }
        if self.network_place(loc) {
            self.settings.opts.sizes_network
        } else {
            self.settings.opts.sizes_ssd || self.settings.opts.sizes_hdd || self.settings.opts.sizes_network
        }
    }

    pub(super) fn measure_allowed(&self, loc: &Location) -> bool {
        if self.network_place(loc) {
            self.settings.opts.sizes_network
        } else {
            self.settings.opts.sizes_ssd || self.settings.opts.sizes_hdd
        }
    }

    pub(super) fn set_sizes_allowed(&mut self, kind: usize, on: bool) {
        match kind {
            0 => self.settings.opts.sizes_ssd = on,
            1 => self.settings.opts.sizes_hdd = on,
            _ => self.settings.opts.sizes_network = on,
        }
        self.each_pane(|a, k| a.tabs.items[k].stop_sizes());
        self.compute_dir_sizes();
        self.dirty = true;
    }

    pub(super) fn dim_alpha(&self) -> u8 {
        ((100 - u32::from(self.settings.opts.inactive_opacity.min(100))) * 255 / 100) as u8
    }

    pub(super) fn scheme(&self) -> Mode {
        match self.look.mode {
            Mode::System => self.settings.opts.scheme,
            m => m,
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/options.rs"]
mod tests;
