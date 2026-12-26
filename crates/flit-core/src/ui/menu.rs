use super::home::Widget;
use super::keymap::Keymap;
use super::layouts::{layout_of_zoom, zoom_title, ZOOM_DETAILS, ZOOM_ICONS, ZOOM_LARGE, ZOOM_LIST, ZOOM_TREE, ZOOM_XL};
use super::sidebar::PlaceCmd;
use super::space_map::MapCmd;
use super::widgets::Paint;
use super::{App, Column, LayoutMode, MENU_COLUMNS};
use crate::archive::{self, Format};
use crate::i18n::S;
use crate::listing::attr;
use crate::location::Location;
use crate::open::OpenTarget;
use crate::path::PathKind;
use crate::provider::Launch;
use crate::render::{Color, Rect};
use crate::sort::{Folders, GroupField, SortField};
use crate::text::{FontStyle, TextBackend};
use std::time::Instant;

const SPLIT_RIGHT_ICON: &str = "split-right";
const SPLIT_BOTTOM_ICON: &str = "split-bottom";
const OPEN_ICON: &str = "\u{E768}";
const OPEN_TAB_ICON: &str = "\u{E923}";
const OPEN_WINDOW_ICON: &str = "\u{E922}";
const TERMINAL_ICON: &str = "\u{E756}";
const PROPERTIES_ICON: &str = "\u{E946}";
const COPY_ICON: &str = "\u{E8C8}";
const PIN_ICON: &str = "\u{E718}";
const PASTE_ICON: &str = "\u{E77F}";
const TRASH_ICON: &str = "\u{E74D}";
const MAP_ICON: &str = "\u{E8A9}";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Check,
    Radio,
    Sort(bool),
}

#[derive(Clone, Debug)]
pub enum MenuImage {
    Pixels { key: u64, bitmap: std::sync::Arc<super::Bitmap> },
    File(crate::FsPath),
    Type(crate::FsPath),
}

impl MenuImage {
    pub fn pixels(bitmap: super::Bitmap) -> Self {
        MenuImage::Pixels { key: crate::hash::hash(&("menu-pixels", bitmap.width, bitmap.height, bitmap.rgba.as_slice())), bitmap: std::sync::Arc::new(bitmap) }
    }

    pub fn key(&self, px: u32) -> u64 {
        match self {
            MenuImage::Pixels { key, .. } => *key,
            MenuImage::File(path) => crate::hash::hash(&("menu-file", path.as_bytes(), px)),
            MenuImage::Type(path) => {
                let name = path.file_name();
                let ext = name.iter().rposition(|&c| c == b'.').map_or(&[][..], |k| &name[k..]);
                crate::hash::hash(&("menu-type", ext.to_ascii_lowercase(), px))
            }
        }
    }
}

impl PartialEq for MenuImage {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (MenuImage::Pixels { key: a, .. }, MenuImage::Pixels { key: b, .. }) => a == b,
            (MenuImage::File(a), MenuImage::File(b)) => a == b,
            (MenuImage::Type(_), MenuImage::Type(_)) => self.key(0) == other.key(0),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuItem {
    Command { label: String, keys: String, checked: bool, stay: bool, mark: Mark, icon: &'static str, image: Option<MenuImage>, disabled: bool },
    Submenu { label: String, items: Vec<MenuItem> },
    Header(String),
    Separator,
}

impl MenuItem {
    pub fn command(label: impl Into<String>, keys: impl Into<String>) -> Self {
        MenuItem::Command { label: label.into(), keys: keys.into(), checked: false, stay: false, mark: Mark::None, icon: "", image: None, disabled: false }
    }

    pub fn checked(mut self, on: bool) -> Self {
        if let MenuItem::Command { checked, .. } = &mut self {
            *checked = on;
        }
        self
    }

    pub fn staying(mut self) -> Self {
        if let MenuItem::Command { stay, .. } = &mut self {
            *stay = true;
        }
        self
    }
}

fn command_icon(cmd: &Cmd) -> &'static str {
    let Cmd::Action(id) = cmd else {
        return match cmd {
            Cmd::FolderProperties(_) => PROPERTIES_ICON,
            Cmd::CopyGitHash(_) => COPY_ICON,
            Cmd::ToggleTag(_) | Cmd::ShowTag(_) | Cmd::OpenTagged(_) => "\u{E8EC}",
            Cmd::User(_) => TERMINAL_ICON,
            Cmd::Place(cmd) => place_icon(cmd),
            Cmd::NewItem(0) => "\u{E8F4}",
            Cmd::NewItem(1) | Cmd::PasteAs(_) => "\u{E71B}",
            Cmd::NewItem(_) => "\u{E8A5}",
            _ => "\u{E8B7}",
        };
    };
    match *id {
        "subfolders.toggle" => "\u{E8F4}",
        "inspector.toggle" => PROPERTIES_ICON,
        "panel.split_right" | "panel.open_right" => SPLIT_RIGHT_ICON,
        "panel.split_bottom" | "panel.open_bottom" => SPLIT_BOTTOM_ICON,
        "tab.new" => super::G_ADD,
        "tab.close" => super::G_CLOSE,
        "options.open" => super::actions::Group::Options.icon(),
        "folder.explorer" | "folder.file_manager" => super::G_FOLDER,
        "view.extensions" => "\u{E8D2}",
        "view.hidden" => "\u{E890}",
        "view.system" => "\u{E7F4}",
        "item.open" | "archive.open" => OPEN_ICON,
        "item.properties" | "file.hashes" => PROPERTIES_ICON,
        "file.copy" | "item.copy_path" | "item.copy_names" | "item.copy_relative_paths" | "item.copy_paths_line" | "item.copy_table" => COPY_ICON,
        "file.cut" => "\u{E8C6}",
        "file.paste" | "file.paste_into" => PASTE_ICON,
        "file.rename" | "file.batch_rename" | "file.metadata" => "\u{E8AC}",
        "item.trash" | "bin.empty" => TRASH_ICON,
        "bin.restore" | "bin.restore_all" => "\u{E777}",
        "file.folder_icon" => "\u{E8B9}",
        "file.folder_icon_reset" => "\u{E72C}",
        "folder.space_map" => MAP_ICON,
        "file.flatten" => "\u{E8F1}",
        "file.new_stream" => super::G_ADD,
        "search.similar" => "\u{E721}",
        "file.shortcut" => "\u{E71B}",
        "nav.refresh" => "\u{E72C}",
        "app.terminal" | "file.run_in_terminal" => TERMINAL_ICON,
        "item.open_tab" => OPEN_TAB_ICON,
        "item.open_window" => OPEN_WINDOW_ICON,
        "item.pin" | "folder.bookmark" => PIN_ICON,
        "folder.open_admin" => super::admin::G_ADMIN,
        "file.new_folder" | "file.new_folder_with_selection" => "\u{E8F4}",
        id if id.starts_with("archive.") => "\u{E7B8}",
        id if id.starts_with("tags.") => "\u{E8EC}",
        id => super::actions::ACTIONS.iter().find(|a| a.id == id).map_or("\u{E8A5}", |a| a.group.icon()),
    }
}

fn place_icon(cmd: &PlaceCmd) -> &'static str {
    match cmd {
        PlaceCmd::Open(_, OpenTarget::NewTab) => OPEN_TAB_ICON,
        PlaceCmd::Open(_, OpenTarget::NewWindow) => OPEN_WINDOW_ICON,
        PlaceCmd::Open(..) | PlaceCmd::OpenFile(_) | PlaceCmd::Mount(_) | PlaceCmd::Launch(Launch::Mount(_) | Launch::Unlock { .. }) => OPEN_ICON,
        PlaceCmd::Reveal(_) => super::G_FOLDER,
        PlaceCmd::CopyPath(_) => COPY_ICON,
        PlaceCmd::Terminal(_) => TERMINAL_ICON,
        PlaceCmd::SpaceMap(_) => MAP_ICON,
        PlaceCmd::Map(cmd) => match cmd {
            MapCmd::Zoom(_) => "\u{E721}",
            MapCmd::Show(_) => super::G_FOLDER,
            MapCmd::Open(_) => OPEN_ICON,
            MapCmd::Copy => COPY_ICON,
            MapCmd::Delete => TRASH_ICON,
            MapCmd::Up => "\u{E74A}",
            MapCmd::Rescan => "\u{E72C}",
            MapCmd::Metric => super::G_DRIVE,
        },
        PlaceCmd::Pin(_) => PIN_ICON,
        PlaceCmd::MovePin(_, by) | PlaceCmd::MovePlace(_, by) | PlaceCmd::Shift(_, by) => {
            if *by < 0 {
                "\u{E70E}"
            } else {
                "\u{E70D}"
            }
        }
        PlaceCmd::HidePlace(_) | PlaceCmd::Forget(_) => super::G_CLOSE,
        PlaceCmd::RestorePlaces | PlaceCmd::RestoreLibraries | PlaceCmd::RestoreAll | PlaceCmd::RestoreOrder | PlaceCmd::DefaultView => "\u{E777}",
        PlaceCmd::Eject(_) | PlaceCmd::Launch(Launch::Eject(_) | Launch::Unmount(_) | Launch::Disconnect(_)) => "\u{E74A}",
        PlaceCmd::Label(_) => "\u{E8AC}",
        PlaceCmd::Properties(_) | PlaceCmd::FileProperties(_) => PROPERTIES_ICON,
        PlaceCmd::Hide(section) => section.glyph(),
        PlaceCmd::Compact => "\u{E8A0}",
        PlaceCmd::NewLibrary | PlaceCmd::Library(_) => "\u{E8F1}",
        PlaceCmd::EmptyBin | PlaceCmd::ClearRecent => TRASH_ICON,
        PlaceCmd::Pane(_, false) => SPLIT_RIGHT_ICON,
        PlaceCmd::Pane(_, true) => SPLIT_BOTTOM_ICON,
        PlaceCmd::Fold(true) => "\u{E70E}",
        PlaceCmd::Fold(false) => "\u{E70D}",
        PlaceCmd::ShowPaths => "\u{E71B}",
        PlaceCmd::ViewMode(mode) => super::details::view_mode_glyph(*mode),
        PlaceCmd::Widget(Widget::QuickAccess) => PIN_ICON,
        PlaceCmd::Widget(Widget::Drives) => super::G_DRIVE,
        PlaceCmd::Widget(Widget::Tags) => "\u{E8EC}",
        PlaceCmd::Widget(Widget::Recent) => "\u{E81C}",
        PlaceCmd::Launch(_) => super::G_FOLDER,
    }
}

pub(super) fn paint_command_icon<B: TextBackend>(p: &mut Paint<B>, slot: Rect, icon: &str, font: FontStyle, ink: Color) {
    if !matches!(icon, SPLIT_RIGHT_ICON | SPLIT_BOTTOM_ICON) {
        p.centered(slot, icon, font, ink);
        return;
    }
    let (w, h) = (font.px().round(), (font.px() * 0.8).round());
    let r = Rect::new(slot.x + (slot.w - w) / 2.0, slot.y + (slot.h - h) / 2.0, w, h).snap();
    let stroke = p.s.round().max(1.0);
    p.g.dl.outline(r, ink, 1.5 * p.s, stroke);
    let divider = if icon == SPLIT_RIGHT_ICON { Rect::new(r.x + ((r.w - stroke) / 2.0).round(), r.y + stroke, stroke, r.h - 2.0 * stroke) } else { Rect::new(r.x + stroke, r.y + ((r.h - stroke) / 2.0).round(), r.w - 2.0 * stroke, stroke) };
    p.g.dl.rect(divider, ink);
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Cmd {
    JsonCopy(super::preview_pane::JsonCopy),
    Action(&'static str),
    NewItem(usize),
    Search { action: &'static str, location: crate::location::Location, folder: bool },
    SearchFacet { category: usize, expression: Option<String> },
    Go(usize),
    Jump(isize),
    Place(super::sidebar::PlaceCmd),
    ToggleTag(usize),
    ShowTag(usize),
    OpenTagged(usize),
    Setting(usize, usize),
    SettingNumber(usize, i64),
    FormChoice(usize, usize),
    PickerOption(Option<usize>, usize),
    GitBranch(usize),
    GitDeleteBranch(usize),
    GitPopStash(String),
    GitApplyStash(String),
    GitDropStash(crate::git::Stash),
    CopyGitHash(String),
    Column(ColumnCmd),
    Types(TypeCmd),
    SortColumn(SortField),
    FolderProperties(crate::FsPath),
    User(crate::provider::Launch),
    Drop(u32),
    PasteAs(crate::provider::LinkKind),
    DropAs(crate::provider::LinkKind),
    Text(super::field::TextCmd),
    CopyAddress(crate::location::Location),
    EditAddress(Option<usize>),
    RenameServer(String),
    RemoveServer(String),
    UndoHistory(u64, crate::undo::Origin, bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ColumnCmd {
    Toggle(Column),
    Shift(Column, bool),
    Fit(Column),
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum TypeCmd {
    Toggle(u64),
    All(bool),
}

pub(super) const FOLDERS: [(Folders, &str, S); 4] =
    [(Folders::First, "view.sort.folders_first", S::MenuSortFoldersFirst), (Folders::Last, "view.sort.files_first", S::MenuSortFilesFirst), (Folders::Mixed, "view.sort.mixed", S::MenuSortMixed), (Folders::HiddenLast, "view.sort.hidden_last", S::MenuSortHiddenLast)];

pub(super) const GROUPS: [(GroupField, &str, S); 11] = [
    (GroupField::None, "view.group.none", S::MenuGroupNone),
    (GroupField::Name, "view.group.name", S::MenuSortName),
    (GroupField::Size, "view.group.size", S::MenuSortSize),
    (GroupField::Created, "view.group.created", S::MenuSortCreated),
    (GroupField::Modified, "view.group.modified", S::MenuSortModified),
    (GroupField::Accessed, "view.group.accessed", S::DetailsColumnAccessed),
    (GroupField::Items, "view.group.items", S::DetailsColumnItems),
    (GroupField::Type, "view.group.type", S::MenuSortType),
    (GroupField::Volume, "view.group.volume", S::DetailsColumnVolume),
    (GroupField::FolderUsage, "view.group.folder_usage", S::DetailsColumnFolderUsage),
    (GroupField::Tag, "view.group.tag", S::MenuSortTags),
];

pub(super) const SHELL_GROUPS: [(GroupField, &str, S); 4] = [
    (GroupField::Dimensions, "view.group.dimensions", S::DetailsColumnDimensions),
    (GroupField::Duration, "view.group.duration", S::DetailsColumnDuration),
    (GroupField::Artist, "view.group.artist", S::DetailsColumnArtist),
    (GroupField::Version, "view.group.version", S::DetailsColumnVersion),
];

pub(super) const COMPUTER_GROUPS: [(GroupField, &str, S); 7] = [
    (GroupField::None, "view.group.none", S::MenuGroupNone),
    (GroupField::Name, "view.group.name", S::MenuSortName),
    (GroupField::Type, "view.group.type", S::MenuSortType),
    (GroupField::Size, "view.group.size", S::MenuSortSize),
    (GroupField::Free, "view.group.free", S::DetailsColumnFree),
    (GroupField::Percent, "view.group.percent", S::DetailsColumnPercent),
    (GroupField::FileSystem, "view.group.file_system", S::DetailsColumnFileSystem),
];

pub(super) const BIN_GROUPS: [(GroupField, &str, S); 5] = [
    (GroupField::None, "view.group.none", S::MenuGroupNone),
    (GroupField::Name, "view.group.name", S::MenuSortName),
    (GroupField::Origin, "view.group.origin", S::MenuSortOrigin),
    (GroupField::Modified, "view.group.modified", S::MenuSortDeleted),
    (GroupField::Size, "view.group.size", S::MenuSortSize),
];

const ZOOM_CHOICES: [(u8, &str); 6] = [(ZOOM_DETAILS, "view.layout.details"), (ZOOM_TREE, "view.layout.tree"), (ZOOM_LIST, "view.layout.list"), (ZOOM_ICONS, "view.layout.icons_m"), (ZOOM_LARGE, "view.layout.icons_l"), (ZOOM_XL, "view.layout.icons_xl")];

const FLIT_LAYOUTS: [(LayoutMode, &str); 3] = [(LayoutMode::Cards, "view.layout.cards"), (LayoutMode::Columns, "view.layout.columns"), (LayoutMode::Adaptive, "view.layout.adaptive")];

fn trimmed(mut items: Vec<MenuItem>) -> Vec<MenuItem> {
    if items.last() == Some(&MenuItem::Separator) {
        items.pop();
    }
    items
}

pub(super) struct Menu<'a> {
    hidden: &'a [&'static str],
    caps: crate::caps::Caps,
    builtin_archives: bool,
    pub(super) keys: &'a Keymap,
    items: Vec<MenuItem>,
    cmds: Vec<Cmd>,
}

impl Menu<'_> {
    fn shown(&self, id: &str) -> bool {
        !self.hidden.contains(&id) && self.caps.supports(id) && (self.builtin_archives || !crate::caps::is_builtin_archive_action(id))
    }

    pub(super) fn place(&mut self, label: &str, cmd: super::sidebar::PlaceCmd, checked: bool) {
        self.command(Cmd::Place(cmd), label, String::new(), checked);
    }

    pub(super) fn place_icon(&mut self, label: &str, cmd: super::sidebar::PlaceCmd, icon: &'static str, disabled: bool) {
        self.items.push(MenuItem::Command { label: label.to_owned(), keys: String::new(), checked: false, stay: false, mark: Mark::None, icon, image: None, disabled });
        self.cmds.push(Cmd::Place(cmd));
    }

    pub(super) fn go(&mut self, label: &str, k: usize, icon: &'static str) {
        self.items.push(MenuItem::Command { label: label.to_owned(), keys: String::new(), checked: false, stay: false, mark: Mark::None, icon, image: None, disabled: false });
        self.cmds.push(Cmd::Go(k));
    }

    pub(super) fn custom(&mut self, label: &str, icon: &'static str, cmd: Cmd) {
        self.items.push(MenuItem::Command { label: label.to_owned(), keys: String::new(), checked: false, stay: false, mark: Mark::None, icon, image: None, disabled: false });
        self.cmds.push(cmd);
    }

    pub(super) fn user(&mut self, label: &str, keys: &str, icon: &'static str, image: Option<MenuImage>, launch: crate::provider::Launch) {
        let icon = if icon.is_empty() { "\u{E756}" } else { icon };
        self.items.push(MenuItem::Command { label: label.to_owned(), keys: keys.to_owned(), checked: false, stay: false, mark: Mark::None, icon, image, disabled: false });
        self.cmds.push(Cmd::User(launch));
    }

    pub(super) fn header(&mut self, label: &str) {
        self.items.push(MenuItem::Header(label.to_owned()));
    }

    pub(super) fn radio_place(&mut self, label: &str, cmd: super::sidebar::PlaceCmd, icon: &'static str, checked: bool) {
        self.items.push(MenuItem::Command { label: label.to_owned(), keys: String::new(), checked, stay: false, mark: Mark::Radio, icon, image: None, disabled: false });
        self.cmds.push(Cmd::Place(cmd));
    }

    pub(super) fn toggle(&mut self, label: &str, cmd: super::sidebar::PlaceCmd, checked: bool) {
        self.items.push(MenuItem::Command { label: label.to_owned(), keys: String::new(), checked, stay: true, mark: Mark::Check, icon: place_icon(&cmd), image: None, disabled: false });
        self.cmds.push(Cmd::Place(cmd));
    }

    fn command(&mut self, cmd: Cmd, label: &str, keys: String, checked: bool) {
        self.marked(cmd, label, keys, checked, Mark::None);
    }

    pub(super) fn entry(&mut self, cmd: Cmd, label: &str, keys: String, mark: Mark, checked: bool, disabled: bool) {
        self.items.push(MenuItem::Command { label: label.to_owned(), keys, checked, stay: mark == Mark::Check && !disabled, mark, icon: command_icon(&cmd), image: None, disabled });
        self.cmds.push(cmd);
    }

    fn marked(&mut self, cmd: Cmd, label: &str, keys: String, checked: bool, mark: Mark) {
        if matches!(cmd, Cmd::Action(id) if !self.shown(id)) {
            return;
        }
        let disabled = matches!(cmd, Cmd::Action(id) if super::actions::ACTIONS.iter().any(|a| a.id == id && a.run.is_none()));
        self.items.push(MenuItem::Command { label: label.to_owned(), keys, checked, stay: false, mark, icon: command_icon(&cmd), image: None, disabled });
        self.cmds.push(cmd);
    }

    pub(super) fn action(&mut self, id: &'static str, label: &str) {
        let keys = self.keys.all_text(id);
        self.command(Cmd::Action(id), label, keys, false);
    }

    pub(super) fn check(&mut self, id: &'static str, label: &str, checked: bool) {
        self.marked(Cmd::Action(id), label, String::new(), checked, Mark::Check);
    }

    fn radio(&mut self, id: &'static str, label: &str, keys: String, checked: bool) {
        self.marked(Cmd::Action(id), label, keys, checked, Mark::Radio);
    }

    fn choices<T: PartialEq>(&mut self, items: &[(T, &'static str, S)], current: T) {
        for (v, id, label) in items {
            self.radio(id, label.t(), String::new(), *v == current);
        }
    }

    pub(super) fn iconed(&mut self, glyph: &'static str) {
        if let Some(MenuItem::Command { icon, .. }) = self.items.last_mut() {
            *icon = glyph;
        }
    }

    pub(super) fn separator(&mut self) {
        if self.items.last().is_some_and(|i| *i != MenuItem::Separator) {
            self.items.push(MenuItem::Separator);
        }
    }

    pub(super) fn submenu(&mut self, label: &str, fill: impl FnOnce(&mut Self)) {
        let outer = std::mem::take(&mut self.items);
        fill(self);
        let items = trimmed(std::mem::replace(&mut self.items, outer));
        if !items.is_empty() {
            self.items.push(MenuItem::Submenu { label: label.to_owned(), items });
        }
    }
}

impl App {
    pub(super) fn selected_folders(&self) -> Vec<Location> {
        let t = self.tab();
        match &t.view {
            Some(v) if !t.view_loc.is_recycle_bin() => v.selected().filter(|&i| v.listing().entries[i as usize].is_dir()).filter_map(|i| t.entry_location(i)).collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn collect(&mut self, fill: impl FnOnce(&Self, &mut Menu)) -> Vec<MenuItem> {
        let mut m = Menu { hidden: &self.menu_hidden, caps: self.caps, builtin_archives: self.builtin_archives, keys: &self.settings.keymap, items: Vec::new(), cmds: Vec::new() };
        fill(self, &mut m);
        let (items, cmds) = (trimmed(m.items), m.cmds);
        self.menu = cmds;
        items
    }

    pub(super) fn build_menu(&mut self, on_items: bool) -> Vec<MenuItem> {
        self.collect(|a, m| if on_items { a.item_menu(m) } else { a.folder_menu(m) })
    }

    pub(super) fn build_header_menu(&mut self, col: Option<Column>) -> Vec<MenuItem> {
        self.collect(|a, m| {
            let (cols, kinds) = (a.tab().columns, a.column_kinds());
            let shown: Vec<Column> = cols.ordered(kinds).into_iter().filter(|&c| cols.shown(c)).collect();
            if let Some(c) = col {
                let k = shown.iter().position(|&x| x == c).unwrap_or(0);
                let fixed = c == Column::Name;
                m.entry(Cmd::Column(ColumnCmd::Shift(c, false)), S::MenuShiftLeft.t(), String::new(), Mark::None, false, fixed || k <= 1);
                m.entry(Cmd::Column(ColumnCmd::Shift(c, true)), S::MenuShiftRight.t(), String::new(), Mark::None, false, fixed || k + 1 >= shown.len());
                m.entry(Cmd::Column(ColumnCmd::Fit(c)), S::MenuSizeFit.t(), String::new(), Mark::None, false, false);
                m.entry(Cmd::Column(ColumnCmd::Toggle(c)), S::MenuCloseColumn.t(), "MouseMiddle".into(), Mark::None, false, fixed);
                m.separator();
            }
            let keys = m.keys.all_text("view.columns.fit");
            m.entry(Cmd::Action("view.columns.fit"), S::MenuSizeAll.t(), keys, Mark::None, false, false);
            m.entry(Cmd::Column(ColumnCmd::Restore), S::MenuRestoreColumns.t(), String::new(), Mark::None, false, cols.is_default());
            m.separator();
            let listed = MENU_COLUMNS.iter().copied().filter(|c| kinds.contains(c));
            let extras = kinds.iter().copied().filter(|c| !MENU_COLUMNS.contains(c));
            for c in listed.chain(extras) {
                m.entry(Cmd::Column(ColumnCmd::Toggle(c)), c.title(), String::new(), Mark::Check, cols.shown(c), c == Column::Name);
            }
            m.separator();
            m.check("view.columns.autofit", S::MenuAutofitColumns.t(), a.prefs.auto_fit);
        })
    }

    pub(super) fn build_layout_menu(&mut self) -> Vec<MenuItem> {
        self.collect(|a, m| a.layout_entries(m))
    }

    pub(super) fn build_types_menu(&mut self, types: &[(u64, String, usize)]) -> Vec<MenuItem> {
        self.collect(|a, m| {
            let t = a.tab();
            m.entry(Cmd::Types(TypeCmd::All(true)), S::FilterToggleAll.t(), String::new(), Mark::None, false, t.hidden_types.is_empty());
            m.entry(Cmd::Types(TypeCmd::All(false)), S::FilterUntoggleAll.t(), String::new(), Mark::None, false, types.iter().all(|x| t.hidden_types.contains(&x.0)));
            m.separator();
            for (key, label, n) in types {
                m.entry(Cmd::Types(TypeCmd::Toggle(*key)), label, n.to_string(), Mark::Check, !t.hidden_types.contains(key), false);
            }
        })
    }

    pub(super) fn build_search_menu(&mut self, on_row: bool) -> Vec<MenuItem> {
        self.collect(|a, m| {
            if on_row {
                if let Some((location, folder)) = a.search_target() {
                    for (action, label, keys) in [
                        ("open", S::MenuOpen, "Enter"),
                        ("reveal", S::MenuOpenFileLocation, "Ctrl+Enter"),
                        ("reveal_tab", S::ActionsItemOpenContainingTab, ""),
                        ("copy", S::MenuCopy, "Ctrl+C"),
                        ("path", if a.caps.unix_paths { S::MenuCopyPath } else { S::MenuCopyAsPath }, "Ctrl+Shift+C"),
                        ("quoted", S::ActionsItemCopyQuotedPath, ""),
                        ("exclude", S::SearchExcludeAction, ""),
                    ] {
                        m.command(Cmd::Search { action, location: location.clone(), folder }, label.t(), keys.into(), false);
                    }
                }
                m.separator();
            }
            m.check("search.group_folder", S::MenuGroupByFolder.t(), a.search.group_folder);
            m.action("search.folders", S::SearchExploreFolders.t());
            m.action("search.within_results", S::SearchExploreWithin.t());
            m.action("search.facets", S::SearchExploreFacets.t());
        })
    }

    pub(super) fn build_tab_menu(&mut self) -> Vec<MenuItem> {
        self.collect(|a, m| {
            let (n, cur) = (a.tabs.items.len(), a.tabs.cur);
            let groups: [&[(&'static str, S, &'static str, bool)]; 4] = [
                &[("tab.shift_left", S::ActionsTabShiftLeft, "\u{E76B}", cur > 0), ("tab.shift_right", S::ActionsTabShiftRight, "\u{E76C}", cur + 1 < n)],
                &[("tab.duplicate", S::ActionsTabDuplicate, "\u{E8C8}", true), ("tab.duplicate_window", S::ActionsTabDuplicateWindow, "\u{E72A}", true)],
                &[
                    ("tab.close", S::ActionsTabClose, "\u{E8BB}", true),
                    ("tab.close_others", S::ActionsTabCloseOthers, "\u{E8BB}", n > 1),
                    ("tab.close_left", S::ActionsTabCloseLeft, "\u{E8BB}", cur > 0),
                    ("tab.close_right", S::ActionsTabCloseRight, "\u{E8BB}", cur + 1 < n),
                    ("tab.close_all", S::ActionsTabCloseAll, "\u{E8BB}", true),
                ],
                &[("tab.move_to_window", S::MenuMoveTabToWindow, "", n > 1), ("tab.reopen", S::MenuReopenClosedTab, "", !a.tabs.closed.is_empty())],
            ];
            for group in groups {
                for &(id, label, icon, live) in group {
                    m.entry(Cmd::Action(id), label.t(), m.keys.all_text(id), Mark::None, false, !live);
                    m.iconed(icon);
                }
                m.separator();
            }
        })
    }

    pub(super) fn build_branch_menu(&mut self) -> Vec<MenuItem> {
        let current = self.git_branch().unwrap_or_default().to_owned();
        let branches = self.git_branches.clone();
        self.collect(|a, m| {
            for (k, b) in branches.iter().enumerate() {
                if !b.remote && b.name != current {
                    m.submenu(&b.name, |m| {
                        m.command(Cmd::GitBranch(k), S::GitBranchSwitch.t(), String::new(), false);
                        m.command(Cmd::GitDeleteBranch(k), S::GitBranchDelete.t(), String::new(), false);
                    });
                } else {
                    m.command(Cmd::GitBranch(k), &b.name, String::new(), b.name == current && !b.remote);
                }
            }
            m.separator();
            m.action("git.new_branch", S::ActionsGitNewBranch.t());
            m.action("git.fetch", S::ActionsGitFetch.t());
            m.action("git.pull", S::ActionsGitPull.t());
            m.action("git.push", S::ActionsGitPush.t());
            if m.shown("git.sync") {
                let ready = a.git_can_sync();
                m.entry(Cmd::Action("git.sync"), S::ActionsGitSync.t(), m.keys.all_text("git.sync"), Mark::None, false, !ready);
                if !ready {
                    m.header(S::GitErrorNoUpstream.t());
                }
            }
            m.separator();
            m.action("git.open_remote", S::ActionsGitOpenRemote.t());
            if let Some(stash) = a.flit_stash() {
                m.command(Cmd::GitPopStash(stash.oid.clone()), S::GitStashRestore.t(), String::new(), false);
            }
            if let Some(g) = a.git_info().filter(|g| !g.stashes.is_empty()) {
                let title = crate::trn!(crate::i18n::P::GitStashCount, g.stashes.len());
                m.submenu(&title, |m| {
                    for stash in g.stashes.iter() {
                        m.submenu(&stash.message, |m| {
                            m.command(Cmd::GitApplyStash(stash.oid.clone()), S::GitStashApply.t(), String::new(), false);
                            m.command(Cmd::GitDropStash(stash.clone()), S::GitStashDrop.t(), String::new(), false);
                        });
                    }
                });
            }
        })
    }

    pub(super) fn list_menu(&mut self, entries: Vec<(String, Cmd, bool)>) -> Vec<MenuItem> {
        let (items, cmds) = entries.into_iter().map(|(label, cmd, checked)| (MenuItem::command(label, String::new()).checked(checked), cmd)).unzip();
        self.menu = cmds;
        items
    }

    pub(super) fn build_tag_menu(&mut self, tag: Option<usize>) -> Vec<MenuItem> {
        self.collect(|_, m| {
            if let Some(k) = tag {
                m.command(Cmd::ShowTag(k), S::MenuShowTagged.t(), String::new(), false);
                m.command(Cmd::OpenTagged(k), S::MenuOpenTagged.t(), String::new(), false);
                m.separator();
            }
            m.action("tags.new", S::MenuNewTag.t());
            m.action("tags.settings", S::MenuManageTags.t());
        })
    }

    fn view_menus(&self, m: &mut Menu) {
        m.submenu(S::MenusSort.t(), |m| self.column_sort_entries(m));
        m.submenu(S::MenusGroup.t(), |m| self.group_entries(m));
    }

    fn column_sort_entries(&self, m: &mut Menu) {
        let t = self.tab();
        let sort = t.view_spec.sort;
        let (cols, kinds) = (t.columns, self.column_kinds());
        for c in cols.ordered(kinds).into_iter().filter(|&c| cols.shown(c)) {
            if let Some(f) = c.field() {
                m.entry(Cmd::SortColumn(f), c.title(), String::new(), Mark::Sort(sort.descending), f == sort.field, false);
            }
        }
        m.separator();
        m.choices(&FOLDERS, sort.folders);
    }

    fn layout_entries(&self, m: &mut Menu) {
        let t = self.tab();
        let current = t.mode.zoomed().then(|| zoom_title(t.zoom));
        for (z, id) in ZOOM_CHOICES {
            let keys = m.keys.all_text(id);
            m.radio(id, zoom_title(z), keys, current == Some(zoom_title(z)));
            m.iconed(layout_of_zoom(z).icon());
        }
        m.separator();
        for (mode, id) in FLIT_LAYOUTS {
            let keys = m.keys.all_text(id);
            m.radio(id, mode.title(), keys, mode == t.mode);
            m.iconed(mode.icon());
        }
        m.check("view.thumbnails", S::MenuShowThumbnails.t(), self.prefs.thumbnails);
        m.check("view.auto_sizes", S::MenuShowFolderSizes.t(), self.prefs.auto_sizes);
    }

    fn group_entries(&self, m: &mut Menu) {
        let t = self.tab();
        let group = t.view_spec.group;
        let computer = t.view_loc.path().kind() == PathKind::Computer;
        m.choices(
            if t.view_loc.is_recycle_bin() {
                &BIN_GROUPS[..]
            } else if computer {
                &COMPUTER_GROUPS[..]
            } else if !self.tags_enabled() {
                &GROUPS[..GROUPS.len() - 1]
            } else {
                &GROUPS[..]
            },
            group.field,
        );
        if self.column_kinds().contains(&Column::ImageSize) && self.props_dir().is_some() {
            m.choices(&SHELL_GROUPS, group.field);
        }
    }

    fn new_entries(&self, m: &mut Menu) {
        let keys = m.keys.all_text("file.new_folder");
        m.command(Cmd::NewItem(0), S::MenuFolder.t(), keys, false);
        m.command(Cmd::NewItem(1), S::MenuShortcut.t(), String::new(), false);
        let dir = self.shell_dir().ok();
        for (k, tpl) in self.nav.sidebar.places.templates.iter().enumerate() {
            m.command(Cmd::NewItem(k + 2), tpl.label(), String::new(), false);
            if let (Some(dir), false, Some(MenuItem::Command { image, .. })) = (&dir, tpl.ext.is_empty(), m.items.last_mut()) {
                *image = Some(MenuImage::Type(dir.join(format!("new{}", tpl.ext).as_bytes())));
            }
        }
    }

    fn item_menu(&self, m: &mut Menu) {
        let t = self.tab();
        let Some(v) = &t.view else { return };
        if t.view_loc.is_recycle_bin() {
            let shell = self.shell_bin();
            m.action("bin.restore", S::UiBinRestore.t());
            m.separator();
            if shell {
                m.action("file.cut", S::MenuCut.t());
                m.separator();
            }
            m.action("item.trash", S::MenuDelete.t());
            if shell {
                m.separator();
                m.action("item.properties", S::MenuProperties.t());
            }
            return;
        }
        let count = v.selected_count();
        let folders = v.selected().filter(|&i| v.listing().entries[i as usize].is_dir()).count();
        let inside = self.archive_view().is_some();
        let files = t.view_loc.path().kind() != PathKind::Computer;
        if folders > 0 && (m.shown("item.open_tab") || m.shown("item.open_window") || m.shown("pane.menu")) {
            m.submenu(S::MenuOpenIn.t(), |m| {
                m.action("item.open", S::MenuOpen.t());
                m.action("item.open_tab", S::MenuOpenInNewTab.t());
                m.action("item.open_window", S::MenuOpenInNewWindow.t());
                if m.shown("pane.menu") {
                    self.item_pane_items(m);
                }
            });
        } else {
            m.action("item.open", S::MenuOpen.t());
        }
        if count == 1 && self.caps.unix_paths && v.listing().saved_servers > 0 {
            let saved = v.selected().next().filter(|&i| i < v.listing().saved_servers);
            if let Some(address) = saved.and_then(|i| std::str::from_utf8(v.listing().name(i)).ok()) {
                m.separator();
                m.custom(S::MenuRename.t(), "\u{E8AC}", Cmd::RenameServer(address.to_owned()));
                m.custom(S::SidebarDriveRemoveServer.t(), "\u{E74D}", Cmd::RemoveServer(address.to_owned()));
                return;
            }
        }
        if inside || !files {
            m.separator();
        }
        if files {
            if !inside {
                m.action("file.cut", S::MenuCut.t());
            }
            m.action("file.copy", S::MenuCopy.t());
            if count == 1 && folders == 1 {
                m.action("file.paste_into", S::MenuPaste.t());
            }
        }
        m.action("item.copy_path", self.as_path_label());
        if files && count > 1 {
            m.submenu(S::MenuCopyList.t(), |m| {
                for (id, label) in super::copy_list::COPY_LISTS.into_iter().filter(|(id, _)| self.can_copy_list(id)) {
                    m.action(id, label.t());
                }
            });
        }
        if let Some(hash) = self.selected_commit_hash() {
            m.command(Cmd::CopyGitHash(hash.to_owned()), S::GitCopyHash.t(), String::new(), false);
        }
        if inside {
            m.separator();
            m.action("archive.extract", S::MenuExtractDialog.t());
            m.action("archive.extract_here", S::MenuExtractNextToArchive.t());
            return;
        }
        if files {
            m.action("file.shortcut", S::MenuCreateShortcut.t());
            m.action("file.rename", S::MenuRename.t());
            if count > 1 {
                m.action("file.batch_rename", S::MenuBatchRename.t());
            }
            m.action("item.trash", S::MenuDelete.t());
        } else if count == 1 && self.labelled_drive().is_some() {
            m.action("file.rename", S::MenuRename.t());
        }
        self.computer_drive_items(m);
        m.separator();
        if folders == count {
            let pinned = self.selected_folders().iter().all(|l| self.nav.sidebar.state.pinned.contains(l));
            m.action("item.pin", if pinned { S::MenuUnpinFromSidebar.t() } else { S::MenuPinToSidebar.t() });
        }
        if self.taggable_here() && m.shown("tags.edit") {
            let (any, all) = self.selection_tags();
            m.submenu(S::MenuEditTags.t(), |m| {
                for (k, tag) in self.tag_defs().iter().enumerate() {
                    m.command(Cmd::ToggleTag(k), &tag.name, String::new(), all & (1 << k) != 0);
                }
                m.separator();
                m.action("tags.new", S::MenuNewTag.t());
                if any != 0 {
                    m.action("tags.remove", S::MenuRemoveTags.t());
                }
            });
        }
        if files {
            m.action("file.new_folder_with_selection", S::MenuNewFolderWithSelection.t());
            if count == 1 && folders == 0 {
                m.action("file.new_stream", S::MenuNewStream.t());
            }
            if folders > 0 {
                m.action("app.terminal", S::MenuOpenInTerminal.t());
                m.action("folder.open_admin", S::ActionsFolderOpenAdmin.t());
            }
            if count == 1 && folders == 1 {
                m.action("folder.space_map", S::SpaceMapTitle.t());
            }
            if count == 1 && folders == 0 && self.rename_target().is_some_and(|i| self.runs_in_terminal(v.listing(), i)) {
                m.action("file.run_in_terminal", S::MenuRunInTerminal.t());
            }
            if count == 1 && folders == 1 && self.map_target().is_some() {
                m.action("file.folder_icon", S::MenuChangeIcon.t());
                let custom = attr::READONLY | attr::SYSTEM;
                if self.rename_target().is_some_and(|i| v.listing().entries[i as usize].attrs & custom != 0) {
                    m.action("file.folder_icon_reset", S::MenuRestoreDefaultIcon.t());
                }
            }
            if self.show_flatten && folders > 0 && folders == count {
                m.action("file.flatten", S::MenuFlattenFolder.t());
            }
            self.media_entries(m);
            if count > 1 && folders == 0 && self.archive_view().is_none() && self.tab().view_loc.provider() == crate::location::ProviderId::Local {
                m.action("file.dedup", S::DedupTitle.t());
            }
            m.separator();
            if m.shown("archive.menu") {
                self.archive_menu(m);
            }
            if count == 1 && folders == 0 {
                m.action("search.similar", S::SearchExploreSimilar.t());
                m.action("file.hashes", S::MenuHashes.t());
                self.segments_menu(m);
                if self.metadata_enabled() && self.tab().view_loc.provider() == crate::location::ProviderId::Local && !self.tab().view_loc.is_recycle_bin() && self.archive_view().is_none() {
                    m.action("file.metadata", S::PortableMetaTitle.t());
                }
            }
        }
        m.separator();
        self.user_entries(m, true);
        m.separator();
        m.action("item.properties", S::MenuProperties.t());
    }

    fn archive_menu(&self, m: &mut Menu) {
        let archives = self.selected_archives();
        if !archives.is_empty() {
            let own = match archives.as_slice() {
                [one] => crate::tr!(S::MenuExtractTo, name = crate::name::display(archive::stem(one.file_name()))),
                _ => S::MenuExtractEach.t().to_owned(),
            };
            m.submenu(S::MenuExtract.t(), |m| {
                m.action("archive.extract", S::MenuExtractFiles.t());
                m.action("archive.extract_here", S::MenuExtractHere.t());
                m.action("archive.smart", S::MenuSmartExtract.t());
                m.action("archive.extract_folder", &own);
                m.action("archive.extract_delete", S::ArchiveExtractDelete.t());
                if archives.len() == 1 {
                    m.action("archive.open", S::MenuOpenAsFolder.t());
                }
            });
        }
        m.submenu(S::MenuCompress.t(), |m| {
            m.action("archive.compress", S::MenuAddToArchive.t());
            m.action("archive.zip", &crate::tr!(S::MenuCompressTo, name = self.quick_name(Format::Zip)));
            m.action("archive.7z", &crate::tr!(S::MenuCompressTo, name = self.quick_name(Format::SevenZ)));
        });
    }

    fn folder_menu(&self, m: &mut Menu) {
        let t = self.tab();
        let files = t.view_loc.path().kind() != PathKind::Computer;
        if self.supports("drive.add_server") {
            m.action("drive.add_server", S::ActionsDriveAddServer.t());
            m.separator();
        }
        self.view_menus(m);
        m.action("nav.refresh", S::MenuRefresh.t());
        m.separator();
        if m.shown("pane.menu") {
            self.here_pane_items(m);
        }
        if t.view_loc.is_recycle_bin() {
            m.action("bin.empty", S::UiBinEmpty.t());
            m.action("bin.restore_all", S::SidebarRestoreAll.t());
            if self.shell_bin() {
                m.separator();
                m.action("item.properties", S::MenuProperties.t());
            }
            return;
        }
        if self.archive_view().is_some() {
            m.action("file.paste", S::MenuPaste.t());
            m.action("archive.extract", S::MenuExtractAll.t());
            if !self.encoding_label().is_empty() {
                m.action("archive.encoding", S::MenuEncodingOfNames.t());
            }
            m.action("item.copy_path", self.as_path_label());
            return;
        }
        if files {
            if m.shown("file.new_item") {
                m.submenu(S::MenuNew.t(), |m| self.new_entries(m));
            }
            m.action("file.paste", S::MenuPaste.t());
            m.action("app.terminal", S::MenuOpenInTerminal.t());
            m.action("folder.file_manager", S::ActionsFolderFileManager.t());
            if self.map_target().is_some() {
                m.action("folder.space_map", S::SpaceMapTitle.t());
            }
            if !t.location().is_admin() {
                m.action("folder.open_admin", S::ActionsFolderOpenAdmin.t());
            }
            if !self.caps.unix_paths && self.shell_dir().is_ok() {
                m.submenu(S::MenuLinksPasteAs.t(), |m| {
                    for (kind, label) in super::ops::LINK_KINDS {
                        m.entry(Cmd::PasteAs(kind), label.t(), String::new(), Mark::None, false, !self.paste_link_allowed(kind));
                    }
                });
            }
        }
        let pinned = self.nav.sidebar.state.pinned.contains(t.location());
        m.action("folder.bookmark", if pinned { S::MenuUnpinFromSidebar.t() } else { S::MenuPinToSidebar.t() });
        m.action("item.copy_path", self.as_path_label());
        m.separator();
        self.user_entries(m, false);
        m.separator();
        if let Some(dir) = t.view_loc.to_windows().filter(|_| files) {
            let keys = m.keys.all_text("item.properties");
            m.entry(Cmd::FolderProperties(dir), S::MenuProperties.t(), keys, Mark::None, false, false);
        }
    }

    pub(super) fn menu_command(&mut self, k: usize, now: Instant) {
        match self.menu.get(k).cloned() {
            Some(Cmd::Action(id)) => {
                self.run_action(id, now);
            }
            Some(Cmd::NewItem(n)) => self.new_item(n),
            Some(Cmd::Search { action, location, folder }) => self.search_command(action, location, folder, now),
            Some(Cmd::SearchFacet { category, expression }) => self.choose_search_facet(category, expression, now),
            Some(Cmd::Go(k)) => self.go_target(k, now),
            Some(Cmd::Jump(n)) => self.jump_history(n, now),
            Some(Cmd::Place(c)) => self.place_command(c, now),
            Some(Cmd::ToggleTag(k)) => self.toggle_tag(k),
            Some(Cmd::ShowTag(k)) => self.show_tag(k),
            Some(Cmd::OpenTagged(k)) => self.open_all_tagged(k, now),
            Some(Cmd::Setting(i, choice)) => self.choose_setting(i, choice),
            Some(Cmd::SettingNumber(i, value)) => self.change_setting(i, super::settings::Value::Number(value)),
            Some(Cmd::FormChoice(k, value)) => self.choose_form_option(k, value),
            Some(Cmd::PickerOption(choice, value)) => self.choose_picker_option(choice, value),
            Some(Cmd::GitBranch(k)) => self.git_switch(k),
            Some(Cmd::GitDeleteBranch(k)) => self.ask_git_delete(k),
            Some(Cmd::GitPopStash(oid)) => self.git_run(crate::git::GitOp::PopStash(oid)),
            Some(Cmd::GitApplyStash(oid)) => self.git_run(crate::git::GitOp::ApplyStash(oid)),
            Some(Cmd::GitDropStash(stash)) => self.ask_git_drop_stash(stash),
            Some(Cmd::CopyGitHash(hash)) => self.effects.push(super::Effect::SetClipboard(hash)),
            Some(Cmd::Column(c)) => self.column_command(c),
            Some(Cmd::Types(c)) => self.types_command(c),
            Some(Cmd::SortColumn(f)) => self.sort_column(f),
            Some(Cmd::FolderProperties(dir)) if !self.caps.unix_paths => self.effects.push(super::Effect::Properties(vec![dir])),
            Some(Cmd::FolderProperties(dir)) => self.properties_for(Some(dir)),
            Some(Cmd::User(launch)) => self.launch(launch),
            Some(Cmd::Drop(effect)) => self.drop_chosen(effect),
            Some(Cmd::PasteAs(kind)) => self.paste_as(kind),
            Some(Cmd::DropAs(kind)) => self.drop_as(kind),
            Some(Cmd::JsonCopy(what)) => self.copy_json(what),
            Some(Cmd::Text(c)) => self.text_command(c, now),
            Some(Cmd::CopyAddress(loc)) => self.effects.push(super::Effect::SetClipboard(self.as_path_text(&loc))),
            Some(Cmd::RenameServer(address)) => self.ask_rename_server(address),
            Some(Cmd::RemoveServer(address)) => self.remove_saved_server(&address),
            Some(Cmd::UndoHistory(id, origin, group)) => self.undo_history_command(id, origin, group),
            Some(Cmd::EditAddress(crumb)) => match crumb {
                Some(i) => self.open_crumb(i),
                None => self.open_address(),
            },
            None => {}
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/menu.rs"]
mod tests;
