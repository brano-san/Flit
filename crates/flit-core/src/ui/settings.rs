pub use super::settings_import::ImportPlan;
use super::home::Widget;
use super::user_menu::{self, UserEntry};
use super::layouts::{LayoutMode, LAYOUTS};
use super::tabbar::Startup;
use super::options::{self, CharKey, CopyPathQuotes, InspectorAt, NewTabShow, Recents};
use super::{App, Column, Effect, Persisted};
use crate::archive::Format;
use crate::fmt::DateFormat;
use crate::i18n::{self, Lang, P, S};
use crate::location::Location;
use crate::path::{is_label, PathKind, COMPUTER_LABEL, HOME_LABEL, RECYCLE_BIN_LABEL};
use crate::open::OpenTarget;
use crate::provider::Resolve;
use crate::sort::{Folders, GroupField, SortField};
use crate::tags::Tag;
use super::keymap::{self, Keymap};
use crate::theme::{Area, Mode};
use serde_json::{Map, Value as Json};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub(super) struct SettingsState {
    pub(super) screen: Option<super::settings_page::SettingsUi>,
    pub(super) animations_wanted: bool,
    pub(super) system_animations: bool,
    pub(super) hide_companions: bool,
    pub(super) metadata_ads: bool,
    pub(super) archive_offer_pending: bool,
    pub(super) background: bool,
    pub(super) portal_picker: bool,
    pub(super) shown_lang: Lang,
    pub(super) folders: super::FolderViews,
    pub(super) saved_filters: Vec<String>,
    pub(super) ui_scale: u32,
    pub(super) content_scale: u32,
    pub(super) system_title_wanted: bool,
    pub(super) keymap: Arc<Keymap>,
    pub(super) opts: options::Opts,
}

impl SettingsState {
    pub(super) fn new(folders: super::FolderViews) -> Self {
        Self {
            screen: None,
            animations_wanted: true,
            system_animations: true,
            hide_companions: false,
            metadata_ads: false,
            archive_offer_pending: false,
            background: false,
            portal_picker: false,
            shown_lang: i18n::lang(),
            folders,
            saved_filters: Vec::new(),
            ui_scale: 100,
            content_scale: 100,
            system_title_wanted: false,
            keymap: keymap::defaults(),
            opts: Default::default(),
        }
    }
}

const MAX_PATHS: usize = 64;
const MAX_STRINGS: usize = 256;
const MAX_TEXT: usize = 4096;
pub const SCHEMA: u64 = 5;
pub const SCHEMA_KEY: &str = "schema";
pub type Migration = fn(&mut Map<String, Json>);
const MIGRATIONS: [Migration; 4] = [browsed_archives_keep_builtin_handling, renamed_commands_keep_their_keys, theme_splits_into_scheme_and_system, unchosen_checkboxes_take_the_new_default];
pub const CHECKBOXES: &str = "files.checkboxes";
pub const SPACING: &str = "appearance.spacing";
pub const CONTENT_SCALE: &str = "appearance.content_scale";
pub const OPACITY: &str = "appearance.inactive_opacity";
pub const CACHE: &str = "advanced.thumb_cache_mb";
pub const LONG_PATHS: &str = "files.long_paths";
pub const TAGS_ENABLED: &str = "general.tags_enabled";
pub const BUILTIN_ARCHIVES: &str = "files.builtin_archives";
pub const NEEDS_BUILTIN_ARCHIVES: [&str; 3] = ["general.menu_compress", "files.archives_as_folders", "files.archive_format"];
pub const PROTOCOL_LINKS: &str = "advanced.protocol_links";
pub const AUTOSTART: &str = "advanced.autostart";
pub const QUICK_ACCESS_SYNC: &str = "advanced.quick_access_sync";
pub const BACKGROUND: &str = "windows.background";
pub const PORTAL_PICKER: &str = "advanced.portal_file_chooser";
pub const WINDOWS_ONLY: [&str; 7] = [LONG_PATHS, QUICK_ACCESS_SYNC, "files.system", "files.streams", "general.menu_stream", "general.shell_submenu", "files.portable_ads"];
pub const WINDOW_TITLE: &str = "appearance.window_title";
pub const LINUX_ONLY: [&str; 2] = [WINDOW_TITLE, PORTAL_PICKER];

fn browsed_archives_keep_builtin_handling(map: &mut Map<String, Json>) {
    if map.get("files.archives_as_folders") == Some(&Json::Bool(true)) {
        map.entry(BUILTIN_ARCHIVES).or_insert(Json::Bool(true));
    }
}

fn unchosen_checkboxes_take_the_new_default(map: &mut Map<String, Json>) {
    if map.get(CHECKBOXES) == Some(&Json::Bool(false)) {
        map.remove(CHECKBOXES);
    }
}

fn theme_splits_into_scheme_and_system(map: &mut Map<String, Json>) {
    let Some(theme) = map.remove("appearance.theme") else { return };
    let system = theme.as_str() == Some("system");
    map.entry("appearance.system_scheme").or_insert(Json::Bool(system));
    if !system {
        map.entry("appearance.color_scheme").or_insert(theme);
    }
}

fn renamed_commands_keep_their_keys(map: &mut Map<String, Json>) {
    let Some(Json::Object(keys)) = map.get_mut("keys") else { return };
    for (old, new) in super::actions::RENAMED {
        if let Some(v) = keys.remove(*old) {
            keys.entry(*new).or_insert(v);
        }
    }
}

pub fn migrate(map: &mut Map<String, Json>, from: u64, current: u64, steps: &[Migration]) -> bool {
    let Some(first) = current.checked_sub(steps.len() as u64).and_then(|oldest| from.checked_sub(oldest)) else { return false };
    let Some(todo) = steps.get(first as usize..) else { return false };
    todo.iter().for_each(|step| step(map));
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Interface,
    Menu,
    Colors,
    Files,
    Data,
    Input,
    Windows,
    Tags,
    Advanced,
    About,
}

impl Page {
    pub const ALL: [Page; 10] = [Page::Interface, Page::Colors, Page::Windows, Page::Files, Page::Data, Page::Input, Page::Menu, Page::Tags, Page::Advanced, Page::About];

    pub fn label(self) -> S {
        match self {
            Page::Interface => S::OptionsGroupInterface,
            Page::Menu => S::MenuEditorPage,
            Page::Colors => S::OptionsGroupColors,
            Page::Files => S::OptionsGroupFiles,
            Page::Data => S::OptionsGroupData,
            Page::Input => S::OptionsGroupInput,
            Page::Windows => S::OptionsGroupWindows,
            Page::Tags => S::SettingsPageTags,
            Page::Advanced => S::SettingsPageAdvanced,
            Page::About => S::SettingsPageAbout,
        }
    }

    pub fn title(self) -> &'static str {
        self.label().t()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ConfirmDelete {
    Always,
    #[default]
    Permanent,
    Never,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ClickOpen {
    #[default]
    Never,
    Touch,
    Mouse,
    Always,
}

impl ClickOpen {
    pub fn opens(self, touch: bool) -> bool {
        match self {
            ClickOpen::Never => false,
            ClickOpen::Touch => touch,
            ClickOpen::Mouse => !touch,
            ClickOpen::Always => true,
        }
    }
}

pub type Choices = &'static [(&'static str, S)];

#[derive(Clone, Copy)]
pub enum Kind {
    Toggle(fn(&App) -> bool, fn(&mut App, bool)),
    Choice(Choices, fn(&App) -> usize, fn(&mut App, usize)),
    Number { min: i64, max: i64, step: i64, unit: S, zero: Option<S>, get: fn(&App) -> i64, set: fn(&mut App, i64) },
    Paths(fn(&App) -> Vec<Location>, fn(&mut App, Vec<Location>)),
    Text(fn(&App) -> String, fn(&mut App, String)),
    Pick(Picker, fn(&App) -> String, fn(&mut App, String)),
    Keys(fn(&App) -> Arc<Keymap>, fn(&mut App, Arc<Keymap>)),
    Strings(fn(&App) -> Vec<String>, fn(&mut App, Vec<String>)),
    Menu(fn(&App) -> Vec<UserEntry>, fn(&mut App, Vec<UserEntry>)),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Picker {
    Color,
    Font,
}

pub struct Setting {
    pub id: &'static str,
    pub page: Page,
    pub title: S,
    pub help: S,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Choice(usize),
    Number(i64),
    Paths(Vec<Location>),
    Text(String),
    Keys(Arc<Keymap>),
    Strings(Vec<String>),
    Menu(Vec<UserEntry>),
}

const fn toggle(id: &'static str, page: Page, title: S, help: S, get: fn(&App) -> bool, set: fn(&mut App, bool)) -> Setting {
    Setting { id, page, title, help, kind: Kind::Toggle(get, set) }
}

const fn choice(id: &'static str, page: Page, title: S, help: S, choices: Choices, get: fn(&App) -> usize, set: fn(&mut App, usize)) -> Setting {
    Setting { id, page, title, help, kind: Kind::Choice(choices, get, set) }
}

const fn pick(id: &'static str, picker: Picker, title: S, help: S, get: fn(&App) -> String, set: fn(&mut App, String)) -> Setting {
    let page = match picker {
        Picker::Color => Page::Colors,
        Picker::Font => Page::Interface,
    };
    Setting { id, page, title, help, kind: Kind::Pick(picker, get, set) }
}

fn pos<T: PartialEq>(all: &[T], v: &T) -> usize {
    all.iter().position(|x| x == v).unwrap_or(0)
}

fn shown_in_menu(a: &App, id: &str) -> bool {
    !a.menu_hidden.contains(&id)
}

fn show_in_menu(a: &mut App, id: &'static str, on: bool) {
    a.menu_hidden.retain(|h| *h != id);
    if !on {
        a.menu_hidden.push(id);
    }
}

fn set_widget(a: &mut App, w: Widget, on: bool) {
    if a.widget_shown(w) != on {
        a.toggle_widget(w);
    }
}

fn set_column(a: &mut App, c: Column, on: bool) {
    if a.prefs.defaults.columns.shown(c) != on {
        a.prefs.defaults.columns.toggle(c);
    }
}

const STARTUP: Choices = &[("continue", S::OptionsChoiceStartupLast), ("new_tab", S::OptionsChoiceStartupRoot), ("pages", S::SettingsChoiceStartupPages)];
const DATES: [DateFormat; 3] = [DateFormat::Universal, DateFormat::System, DateFormat::Application];
const DATE_CHOICES: Choices = &[("universal", S::SettingsChoiceDateUniversal), ("system", S::SettingsChoiceDateSystem), ("application", S::SettingsChoiceDateApplication)];
const UNITS: Choices = &[("binary", S::SettingsChoiceUnitsBinary), ("decimal", S::SettingsChoiceUnitsDecimal)];
const COPY_PATH_QUOTES: [CopyPathQuotes; 3] = [CopyPathQuotes::System, CopyPathQuotes::Always, CopyPathQuotes::Never];
const COPY_PATH_QUOTE_CHOICES: Choices = &[("system", S::SettingsChoiceCopyPathQuotesSystem), ("always", S::SettingsChoiceCopyPathQuotesAlways), ("never", S::SettingsChoiceCopyPathQuotesNever)];
const CONFIRMS: [ConfirmDelete; 3] = [ConfirmDelete::Always, ConfirmDelete::Permanent, ConfirmDelete::Never];
const CONFIRM_CHOICES: Choices = &[("always", S::SettingsChoiceConfirmAlways), ("permanent", S::SettingsChoiceConfirmPermanent), ("never", S::SettingsChoiceConfirmNever)];
const CONFLICTS: [Option<Resolve>; 6] = [None, Some(Resolve::KeepBoth), Some(Resolve::Replace), Some(Resolve::Skip), Some(Resolve::SkipSame), Some(Resolve::ReplaceOlder)];
const CONFLICT_CHOICES: Choices = &[
    ("ask", S::SettingsChoiceConflictAsk),
    ("keep_both", S::SettingsChoiceConflictKeepBoth),
    ("replace", S::SettingsChoiceConflictReplace),
    ("skip", S::SettingsChoiceConflictSkip),
    ("skip_same", S::SettingsChoiceConflictSkipSame),
    ("replace_older", S::SettingsChoiceConflictReplaceOlder),
];
const LAYOUT_CHOICES: Choices =
    &[("details", S::SettingsChoiceLayoutDetails), ("list", S::SettingsChoiceLayoutList), ("cards", S::SettingsChoiceLayoutCards), ("columns", S::SettingsChoiceLayoutColumns), ("grid", S::SettingsChoiceLayoutGrid), ("adaptive", S::SettingsChoiceLayoutAdaptive)];
const SORTS: [SortField; 6] = [SortField::Name, SortField::Modified, SortField::Created, SortField::Size, SortField::Type, SortField::Tag];
const SORT_CHOICES: Choices = &[("name", S::SettingsChoiceSortName), ("modified", S::SettingsChoiceSortModified), ("created", S::SettingsChoiceSortCreated), ("size", S::SettingsChoiceSortSize), ("type", S::SettingsChoiceSortType), ("tags", S::SettingsChoiceSortTags)];
const FOLDERS: [Folders; 4] = [Folders::First, Folders::Last, Folders::Mixed, Folders::HiddenLast];
const FOLDER_CHOICES: Choices = &[("first", S::SettingsChoiceFolderFirst), ("last", S::SettingsChoiceFolderLast), ("mixed", S::SettingsChoiceFolderMixed), ("hidden_last", S::SettingsChoiceFolderHiddenLast)];
const GROUPS: [GroupField; 7] = [GroupField::None, GroupField::Name, GroupField::Modified, GroupField::Created, GroupField::Size, GroupField::Type, GroupField::Tag];
const GROUP_CHOICES: Choices = &[
    ("none", S::SettingsChoiceGroupNone),
    ("name", S::SettingsChoiceGroupName),
    ("modified", S::SettingsChoiceGroupModified),
    ("created", S::SettingsChoiceGroupCreated),
    ("size", S::SettingsChoiceGroupSize),
    ("type", S::SettingsChoiceGroupType),
    ("tags", S::SettingsChoiceGroupTags),
];
const ARCHIVES: [Format; 4] = Format::WRITABLE;
const ARCHIVE_CHOICES: Choices = &[("zip", S::SettingsChoiceArchiveZip), ("7z", S::SettingsChoiceArchive7z), ("tar", S::SettingsChoiceArchiveTar), ("gz", S::SettingsChoiceArchiveGz)];
const SCHEMES: [Mode; 2] = [Mode::Dark, Mode::Light];
const SCHEME_CHOICES: Choices = &[("dark", S::SettingsChoiceThemeDark), ("light", S::SettingsChoiceThemeLight)];
const THUMB_CHOICES: Choices = &[("local", S::OptionsChoiceThumbsLocal), ("always", S::OptionsChoiceThumbsAlways), ("never", S::OptionsChoiceThumbsNever)];
const RECENTS: [Recents; 3] = [Recents::Persistent, Recents::Session, Recents::Never];
const RECENT_CHOICES: Choices = &[("persistent", S::OptionsChoiceRecentsPersistent), ("session", S::OptionsChoiceRecentsSession), ("never", S::OptionsChoiceRecentsNever)];
const CHARS: [CharKey; 2] = [CharKey::Filter, CharKey::Select];
const CHAR_CHOICES: Choices = &[("filter", S::OptionsChoiceCharFilter), ("select", S::OptionsChoiceCharSelect)];
const INSPECTORS: [InspectorAt; 3] = [InspectorAt::Auto, InspectorAt::Right, InspectorAt::Below];
const INSPECTOR_CHOICES: Choices = &[("auto", S::OptionsChoiceInspectorAuto), ("right", S::OptionsChoiceInspectorRight), ("below", S::OptionsChoiceInspectorBelow)];
const INSPECTOR_VIEWS: Choices = &[("rendered", S::PreviewViewRendered), ("original", S::PreviewViewOriginal)];
const SVG_BACKGROUNDS: Choices = &[("checker", S::PreviewSvgChecker), ("white", S::PreviewSvgWhite), ("black", S::PreviewSvgBlack)];
const RULE_LAYOUTS: [Option<LayoutMode>; 5] = [None, Some(LayoutMode::Details), Some(LayoutMode::List), Some(LayoutMode::Cards), Some(LayoutMode::Grid)];
const RULE_CHOICES: Choices = &[("off", S::SettingsChoiceLogOff), ("details", S::LayoutsDetails), ("list", S::LayoutsList), ("cards", S::LayoutsCards), ("grid", S::LayoutsGrid)];
const PICTURE_LAYOUTS: [LayoutMode; 4] = [LayoutMode::Grid, LayoutMode::Details, LayoutMode::List, LayoutMode::Cards];
const PICTURE_CHOICES: Choices = &[("grid", S::LayoutsGrid), ("details", S::LayoutsDetails), ("list", S::LayoutsList), ("cards", S::LayoutsCards)];
const NEW_TABS: [NewTabShow; 3] = [NewTabShow::Current, NewTabShow::Root, NewTabShow::Home];
const NEW_TAB_CHOICES: Choices = &[("current", S::OptionsChoiceNewTabCurrent), ("root", S::OptionsChoiceNewTabRoot), ("home", S::OptionsChoiceNewTabHome)];
const OPS_CHOICES: Choices = &[("during", S::SettingsChoiceOpsDuring), ("always", S::SettingsChoiceOpsAlways)];
const TITLE_CHOICES: Choices = &[("flit", S::SettingsChoiceTitleFlit), ("system", S::SettingsChoiceTitleSystem)];
const CLICKS: [ClickOpen; 4] = [ClickOpen::Never, ClickOpen::Touch, ClickOpen::Mouse, ClickOpen::Always];
const CLICK_CHOICES: Choices = &[("never", S::SettingsChoiceClickNever), ("touch", S::SettingsChoiceClickTouch), ("mouse", S::SettingsChoiceClickMouse), ("always", S::SettingsChoiceClickAlways)];
const AREA_HELP: S = S::SettingsHelpAreaColor;
pub const MENU_KIND: &str = "menu.edit_kind";
const MENU_KINDS: Choices = &[("file", S::UserMenuFiles), ("folder", S::UserMenuFolders), ("background", S::UserMenuBackground)];

const fn menu_list(id: &'static str, get: fn(&App) -> Vec<String>, set: fn(&mut App, Vec<String>)) -> Setting {
    Setting { id, page: Page::Menu, title: S::MenuEditorStoredTitle, help: S::MenuEditorStoredHelp, kind: Kind::Strings(get, set) }
}
pub const LOG_LEVEL: &str = "advanced.log_level";
pub const LOG_DEFAULT: usize = 1;
pub const DEFAULT_MANAGER: &str = "advanced.default_manager";
pub const CHECK_UPDATES: &str = "updates.check_on_start";
const LOG_CHOICES: Choices = &[("off", S::SettingsChoiceLogOff), ("error", S::SettingsChoiceLogError), ("warn", S::SettingsChoiceLogWarn), ("info", S::SettingsChoiceLogInfo), ("debug", S::SettingsChoiceLogDebug)];

pub const LANGUAGE: &str = "general.language";
const LANGUAGE_CHOICES: Choices = &[
    ("system", S::SettingsChoiceLanguageSystem),
    ("en", S::SettingsChoiceLanguageEn),
    ("ru", S::SettingsChoiceLanguageRu),
    ("de", S::SettingsChoiceLanguageDe),
    ("fr", S::SettingsChoiceLanguageFr),
    ("es", S::SettingsChoiceLanguageEs),
    ("uk", S::SettingsChoiceLanguageUk),
    ("zh-CN", S::SettingsChoiceLanguageZhCn),
];

pub fn language_of(choice: usize) -> Lang {
    choice.checked_sub(1).and_then(|k| Lang::ALL.get(k).copied()).unwrap_or_else(i18n::system_lang)
}

pub static SETTINGS: &[Setting] = &[
    pick("appearance.font", Picker::Font, S::OptionsTitleFont, S::OptionsHelpFont, |a| a.look.font.clone(), |a, v| a.set_ui_font(&v)),
    Setting {
        id: "appearance.scale",
        page: Page::Interface,
        title: S::OptionsTitleScale,
        help: S::OptionsHelpScale,
        kind: Kind::Number { min: super::UI_SCALE.0 as i64, max: super::UI_SCALE.1 as i64, step: 10, unit: S::SettingsUnitPercent, zero: None, get: |a| a.ui_scale() as i64, set: |a, v| a.set_ui_scale(v as u32) },
    },
    Setting {
        id: CONTENT_SCALE,
        page: Page::Interface,
        title: S::OptionsTitleContentScale,
        help: S::OptionsHelpContentScale,
        kind: Kind::Number { min: super::UI_SCALE.0 as i64, max: super::UI_SCALE.1 as i64, step: 10, unit: S::SettingsUnitPercent, zero: None, get: |a| a.content_scale() as i64, set: |a, v| a.set_content_scale(v as u32) },
    },
    Setting { id: "appearance.inspector_font", page: Page::Interface, title: S::OptionsTitleInspectorFont, help: S::OptionsHelpInspectorFont, kind: Kind::Text(|a| a.settings.opts.inspector_font.clone(), |a, v| a.set_inspector_font(v)) },
    Setting {
        id: "appearance.inspector_font_size",
        page: Page::Interface,
        title: S::OptionsTitleInspectorFontSize,
        help: S::OptionsHelpInspectorFontSize,
        kind: Kind::Number { min: options::INSPECTOR_SIZE.0, max: options::INSPECTOR_SIZE.2, step: 1, unit: S::OptionsUnitPoints, zero: None, get: |a| a.settings.opts.inspector_size as i64, set: |a, v| a.set_inspector_size(v as u8) },
    },
    Setting {
        id: SPACING,
        page: Page::Interface,
        title: S::OptionsTitleSpacing,
        help: S::OptionsHelpSpacing,
        kind: Kind::Number { min: 0, max: 100, step: 10, unit: S::SettingsUnitPercent, zero: None, get: |a| a.settings.opts.spacing as i64, set: |a, v| a.set_spacing(v as u8) },
    },
    toggle("appearance.animations", Page::Interface, S::OptionsTitleAnimations, S::OptionsHelpAnimations, |a| a.settings.animations_wanted, |a, on| a.set_animations_wanted(on)),
    toggle("appearance.round_corners", Page::Interface, S::OptionsTitleRoundCorners, S::OptionsHelpRoundCorners, |a| a.round_corners, |a, on| a.round_corners = on),
    choice(LANGUAGE, Page::Interface, S::SettingsTitleGeneralLanguage, S::SettingsHelpGeneralLanguage, LANGUAGE_CHOICES, |a| a.language, |a, i| a.set_language(i)),
    choice("general.date_format", Page::Interface, S::SettingsTitleGeneralDateFormat, S::SettingsHelpGeneralDateFormat, DATE_CHOICES, |a| pos(&DATES, &a.style.dates), |a, i| a.set_style(|s| s.dates = DATES[i])),
    toggle("appearance.tab_actions", Page::Interface, S::SettingsTitleAppearanceTabActions, S::SettingsHelpAppearanceTabActions, |a| a.tab_actions_button, |a, on| a.tab_actions_button = on),
    choice("appearance.ops_button", Page::Interface, S::SettingsTitleAppearanceOpsButton, S::SettingsHelpAppearanceOpsButton, OPS_CHOICES, |a| usize::from(a.ops_button_always), |a, i| a.ops_button_always = i == 1),
    toggle("appearance.status_bar", Page::Interface, S::SettingsTitleAppearanceStatusBar, S::SettingsHelpAppearanceStatusBar, |a| a.prefs.status_bar, |a, on| a.set_pref(|p| &mut p.status_bar, on)),
    choice(WINDOW_TITLE, Page::Interface, S::SettingsTitleAppearanceWindowTitle, S::SettingsHelpAppearanceWindowTitle, TITLE_CHOICES, |a| usize::from(a.settings.system_title_wanted), |a, i| a.set_system_title_wanted(i == 1)),
    toggle("general.shell_submenu", Page::Menu, S::SettingsTitleGeneralShellSubmenu, S::SettingsHelpGeneralShellSubmenu, |a| !a.shell_items_inline, |a, on| a.shell_items_inline = !on),
    toggle("general.menu_open_tab", Page::Menu, S::SettingsTitleGeneralMenuOpenTab, S::SettingsHelpGeneralMenuOpenTab, |a| shown_in_menu(a, "item.open_tab"), |a, on| show_in_menu(a, "item.open_tab", on)),
    toggle("general.menu_open_window", Page::Menu, S::SettingsTitleGeneralMenuOpenWindow, S::SettingsHelpGeneralMenuOpenWindow, |a| shown_in_menu(a, "item.open_window"), |a, on| show_in_menu(a, "item.open_window", on)),
    toggle("general.menu_copy_path", Page::Menu, S::SettingsTitleGeneralMenuCopyPath, S::SettingsHelpGeneralMenuCopyPath, |a| shown_in_menu(a, "item.copy_path"), |a, on| show_in_menu(a, "item.copy_path", on)),
    toggle("general.menu_shortcut", Page::Menu, S::SettingsTitleGeneralMenuShortcut, S::SettingsHelpGeneralMenuShortcut, |a| shown_in_menu(a, "file.shortcut"), |a, on| show_in_menu(a, "file.shortcut", on)),
    toggle(
        "general.menu_new_folder_with_selection",
        Page::Menu,
        S::SettingsTitleGeneralMenuNewFolderWithSelection,
        S::SettingsHelpGeneralMenuNewFolderWithSelection,
        |a| shown_in_menu(a, "file.new_folder_with_selection"),
        |a, on| show_in_menu(a, "file.new_folder_with_selection", on),
    ),
    toggle("general.menu_stream", Page::Menu, S::SettingsTitleGeneralMenuStream, S::SettingsHelpGeneralMenuStream, |a| shown_in_menu(a, "file.new_stream"), |a, on| show_in_menu(a, "file.new_stream", on)),
    toggle("general.menu_panes", Page::Menu, S::SettingsTitleGeneralMenuPanes, S::SettingsHelpGeneralMenuPanes, |a| shown_in_menu(a, "pane.menu"), |a, on| show_in_menu(a, "pane.menu", on)),
    toggle("general.menu_pin", Page::Menu, S::SettingsTitleGeneralMenuPin, S::SettingsHelpGeneralMenuPin, |a| shown_in_menu(a, "item.pin"), |a, on| show_in_menu(a, "item.pin", on)),
    toggle("general.menu_terminal", Page::Menu, S::SettingsTitleGeneralMenuTerminal, S::SettingsHelpGeneralMenuTerminal, |a| shown_in_menu(a, "app.terminal"), |a, on| show_in_menu(a, "app.terminal", on)),
    toggle(TAGS_ENABLED, Page::Tags, S::SettingsTitleGeneralTagsEnabled, S::SettingsHelpGeneralTagsEnabled, App::tags_enabled, App::set_tags_enabled),
    toggle("general.menu_tags", Page::Menu, S::SettingsTitleGeneralMenuTags, S::SettingsHelpGeneralMenuTags, |a| shown_in_menu(a, "tags.edit"), |a, on| show_in_menu(a, "tags.edit", on)),
    toggle("general.menu_compress", Page::Menu, S::SettingsTitleGeneralMenuCompress, S::SettingsHelpGeneralMenuCompress, |a| shown_in_menu(a, "archive.menu"), |a, on| show_in_menu(a, "archive.menu", on)),
    toggle("advanced.flatten_in_menu", Page::Menu, S::SettingsTitleAdvancedFlattenInMenu, S::SettingsHelpAdvancedFlattenInMenu, |a| a.show_flatten, |a, on| a.show_flatten = on),
    toggle("appearance.system_scheme", Page::Colors, S::OptionsTitleSystemScheme, S::OptionsHelpSystemScheme, |a| a.look.mode == Mode::System, |a, on| a.set_system_scheme(on)),
    choice("appearance.color_scheme", Page::Colors, S::OptionsTitleColorScheme, S::OptionsHelpColorScheme, SCHEME_CHOICES, |a| pos(&SCHEMES, &a.scheme()), |a, i| a.set_scheme(SCHEMES[i])),
    toggle("appearance.alternating_rows", Page::Colors, S::OptionsTitleAlternatingRows, S::OptionsHelpAlternatingRows, |a| a.settings.opts.alternating, |a, on| a.settings.opts.alternating = on),
    Setting {
        id: OPACITY,
        page: Page::Colors,
        title: S::OptionsTitleInactiveOpacity,
        help: S::OptionsHelpInactiveOpacity,
        kind: Kind::Number { min: 0, max: 100, step: 10, unit: S::SettingsUnitPercent, zero: None, get: |a| a.settings.opts.inactive_opacity as i64, set: |a, v| a.settings.opts.inactive_opacity = v as u8 },
    },
    pick("appearance.background", Picker::Color, S::SettingsTitleAppearanceBackground, S::SettingsHelpAppearanceBackground, |a| a.look.background.key(), |a, v| a.set_background(&v)),
    Setting { id: "appearance.background_image", page: Page::Colors, title: S::SettingsTitleAppearanceBackgroundImage, help: S::SettingsHelpAppearanceBackgroundImage, kind: Kind::Text(|a| a.look.backdrop_path.clone(), |a, v| a.set_backdrop(v)) },
    pick("appearance.color_address", Picker::Color, S::SettingsTitleAppearanceColorAddress, AREA_HELP, |a| a.look.areas[Area::Address as usize].key(), |a, v| a.set_area_color(Area::Address, &v)),
    pick("appearance.color_toolbar", Picker::Color, S::SettingsTitleAppearanceColorToolbar, AREA_HELP, |a| a.look.areas[Area::Toolbar as usize].key(), |a, v| a.set_area_color(Area::Toolbar, &v)),
    pick("appearance.color_sidebar", Picker::Color, S::SettingsTitleAppearanceColorSidebar, AREA_HELP, |a| a.look.areas[Area::Sidebar as usize].key(), |a, v| a.set_area_color(Area::Sidebar, &v)),
    pick("appearance.color_files", Picker::Color, S::SettingsTitleAppearanceColorFiles, AREA_HELP, |a| a.look.areas[Area::Files as usize].key(), |a, v| a.set_area_color(Area::Files, &v)),
    pick("appearance.color_pane", Picker::Color, S::SettingsTitleAppearanceColorPane, AREA_HELP, |a| a.look.areas[Area::Pane as usize].key(), |a, v| a.set_area_color(Area::Pane, &v)),
    toggle("files.extensions", Page::Files, S::OptionsTitleShowExtension, S::OptionsHelpShowExtension, |a| a.prefs.show_extensions, |a, on| a.set_pref(|p| &mut p.show_extensions, on)),
    toggle(LONG_PATHS, Page::Files, S::OptionsTitleLongPaths, S::OptionsHelpLongPaths, |_| true, |_, _| {}),
    toggle("files.compact_paths", Page::Files, S::OptionsTitleCompactPaths, S::OptionsHelpCompactPaths, |a| a.settings.opts.compact_paths, |a, on| a.set_compact_paths(on)),
    toggle("files.breadcrumbs", Page::Files, S::OptionsTitleBreadcrumbs, S::OptionsHelpBreadcrumbs, |a| a.settings.opts.breadcrumbs, |a, on| a.settings.opts.breadcrumbs = on),
    choice(
        "files.copy_path_quotes",
        Page::Files,
        S::SettingsTitleFilesCopyPathQuotes,
        S::SettingsHelpFilesCopyPathQuotes,
        COPY_PATH_QUOTE_CHOICES,
        |a| pos(&COPY_PATH_QUOTES, &a.settings.opts.copy_path_quotes),
        |a, i| a.settings.opts.copy_path_quotes = COPY_PATH_QUOTES[i],
    ),
    toggle("files.show_hidden", Page::Files, S::OptionsTitleShowHidden, S::OptionsHelpShowHidden, |a| a.show_hidden, |a, on| a.set_show_hidden(on)),
    toggle("files.system", Page::Files, S::OptionsTitleShowSystem, S::OptionsHelpShowSystem, |a| a.prefs.show_system, |a, on| a.set_pref(|p| &mut p.show_system, on)),
    toggle("files.dotfiles", Page::Files, S::SettingsTitleFilesDotfiles, S::SettingsHelpFilesDotfiles, |a| a.prefs.show_dotfiles, |a, on| a.set_pref(|p| &mut p.show_dotfiles, on)),
    toggle(
        "files.streams",
        Page::Files,
        S::SettingsTitleFilesStreams,
        S::SettingsHelpFilesStreams,
        |a| a.prefs.show_streams,
        |a, on| {
            if a.prefs.show_streams != on {
                a.toggle_streams(Instant::now());
            }
        },
    ),
    choice("files.confirm_delete", Page::Files, S::SettingsTitleFilesConfirmDelete, S::SettingsHelpFilesConfirmDelete, CONFIRM_CHOICES, |a| pos(&CONFIRMS, &a.confirm_delete), |a, i| a.confirm_delete = CONFIRMS[i]),
    toggle("files.warn_extension", Page::Files, S::SettingsTitleFilesWarnExtension, S::SettingsHelpFilesWarnExtension, |a| a.warn_extension_change, |a, on| a.warn_extension_change = on),
    choice("files.conflicts", Page::Files, S::SettingsTitleFilesConflicts, S::SettingsHelpFilesConflicts, CONFLICT_CHOICES, |a| pos(&CONFLICTS, &a.conflict_default), |a, i| a.conflict_default = CONFLICTS[i]),
    choice("files.size_units", Page::Files, S::SettingsTitleFilesSizeUnits, S::SettingsHelpFilesSizeUnits, UNITS, |a| usize::from(a.style.decimal), |a, i| a.set_style(|s| s.decimal = i == 1)),
    toggle(BUILTIN_ARCHIVES, Page::Files, S::SettingsTitleFilesBuiltinArchives, S::SettingsHelpFilesBuiltinArchives, |a| a.builtin_archives, |a, on| a.builtin_archives = on),
    toggle("files.archives_as_folders", Page::Files, S::SettingsTitleFilesArchivesAsFolders, S::SettingsHelpFilesArchivesAsFolders, |a| a.archives_as_folders, |a, on| a.archives_as_folders = on),
    choice(
        "files.archive_format",
        Page::Files,
        S::SettingsTitleFilesArchiveFormat,
        S::SettingsHelpFilesArchiveFormat,
        ARCHIVE_CHOICES,
        |a| pos(&ARCHIVES, &a.archive.prefs.compression.format),
        |a, i| {
            let c = &mut a.archive.prefs.compression;
            (c.format, c.level) = (ARCHIVES[i], ARCHIVES[i].default_level());
        },
    ),
    toggle("layout.same_for_all", Page::Files, S::SettingsTitleLayoutSameForAll, S::SettingsHelpLayoutSameForAll, |a| a.prefs.same_for_all, |a, on| a.set_pref(|p| &mut p.same_for_all, on)),
    choice("layout.default_layout", Page::Files, S::SettingsTitleLayoutDefaultLayout, S::SettingsHelpLayoutDefaultLayout, LAYOUT_CHOICES, |a| pos(&LAYOUTS, &a.prefs.defaults.layout), |a, i| a.prefs.defaults.layout = LAYOUTS[i]),
    choice("layout.default_sort", Page::Files, S::SettingsTitleLayoutDefaultSort, S::SettingsHelpLayoutDefaultSort, SORT_CHOICES, |a| pos(&SORTS, &a.prefs.defaults.sort.field), |a, i| a.prefs.defaults.sort.field = SORTS[i]),
    toggle("layout.default_descending", Page::Files, S::SettingsTitleLayoutDefaultDescending, S::SettingsHelpLayoutDefaultDescending, |a| a.prefs.defaults.sort.descending, |a, on| a.prefs.defaults.sort.descending = on),
    choice("layout.default_folders", Page::Files, S::SettingsTitleLayoutDefaultFolders, S::SettingsHelpLayoutDefaultFolders, FOLDER_CHOICES, |a| pos(&FOLDERS, &a.prefs.defaults.sort.folders), |a, i| a.prefs.defaults.sort.folders = FOLDERS[i]),
    choice("layout.default_group", Page::Files, S::SettingsTitleLayoutDefaultGroup, S::SettingsHelpLayoutDefaultGroup, GROUP_CHOICES, |a| pos(&GROUPS, &a.prefs.defaults.group.field), |a, i| a.prefs.defaults.group.field = GROUPS[i]),
    toggle("layout.column_modified", Page::Files, S::SettingsTitleLayoutColumnModified, S::SettingsHelpLayoutColumnModified, |a| a.prefs.defaults.columns.shown(Column::Modified), |a, on| set_column(a, Column::Modified, on)),
    toggle("layout.column_created", Page::Files, S::SettingsTitleLayoutColumnCreated, S::SettingsHelpLayoutColumnCreated, |a| a.prefs.defaults.columns.shown(Column::Created), |a, on| set_column(a, Column::Created, on)),
    toggle("layout.column_type", Page::Files, S::SettingsTitleLayoutColumnType, S::SettingsHelpLayoutColumnType, |a| a.prefs.defaults.columns.shown(Column::Type), |a, on| set_column(a, Column::Type, on)),
    toggle("layout.column_size", Page::Files, S::SettingsTitleLayoutColumnSize, S::SettingsHelpLayoutColumnSize, |a| a.prefs.defaults.columns.shown(Column::Size), |a, on| set_column(a, Column::Size, on)),
    toggle(
        "layout.column_git_status",
        Page::Files,
        S::GitColumnStatus,
        S::DescribeViewColumnGitStatus,
        |a| a.prefs.defaults.columns.shown(Column::GitStatus),
        |a, on| {
            set_column(a, Column::GitStatus, on);
            a.each_pane(|app, k| {
                let tab = &app.tabs.items[k];
                if !app.has_saved_view(tab.location()) && tab.columns.shown(Column::GitStatus) != on {
                    app.tabs.items[k].columns.toggle(Column::GitStatus);
                }
            });
        },
    ),
    toggle("layout.column_tags", Page::Files, S::SettingsTitleLayoutColumnTags, S::SettingsHelpLayoutColumnTags, |a| a.prefs.defaults.columns.shown(Column::Tag), |a, on| set_column(a, Column::Tag, on)),
    toggle(
        "layout.auto_fit",
        Page::Files,
        S::SettingsTitleLayoutAutoFit,
        S::SettingsHelpLayoutAutoFit,
        |a| a.prefs.auto_fit,
        |a, on| {
            if a.prefs.auto_fit != on {
                a.toggle_auto_fit();
            }
        },
    ),
    choice(
        "layout.rule_network",
        Page::Files,
        S::LayoutsRulesNetwork,
        S::LayoutsRulesNetworkHelp,
        RULE_CHOICES,
        |a| pos(&RULE_LAYOUTS, &a.settings.opts.view_rules.network),
        |a, i| {
            a.settings.opts.view_rules.network = RULE_LAYOUTS[i];
            a.refresh_view_rules();
        },
    ),
    choice(
        "layout.rule_removable",
        Page::Files,
        S::LayoutsRulesRemovable,
        S::LayoutsRulesRemovableHelp,
        RULE_CHOICES,
        |a| pos(&RULE_LAYOUTS, &a.settings.opts.view_rules.removable),
        |a, i| {
            a.settings.opts.view_rules.removable = RULE_LAYOUTS[i];
            a.refresh_view_rules();
        },
    ),
    choice(
        "layout.rule_archive",
        Page::Files,
        S::LayoutsRulesArchive,
        S::LayoutsRulesArchiveHelp,
        RULE_CHOICES,
        |a| pos(&RULE_LAYOUTS, &a.settings.opts.view_rules.archive),
        |a, i| {
            a.settings.opts.view_rules.archive = RULE_LAYOUTS[i];
            a.refresh_view_rules();
        },
    ),
    toggle("layout.rule_search_grid", Page::Files, S::LayoutsRulesSearch, S::LayoutsRulesSearchHelp, |a| a.settings.opts.view_rules.search_grid, |a, on| a.settings.opts.view_rules.search_grid = on),
    Setting {
        id: "layout.rule_pictures_min",
        page: Page::Files,
        title: S::LayoutsRulesPicturesShare,
        help: S::LayoutsRulesPicturesShareHelp,
        kind: Kind::Number {
            min: 0,
            max: 100,
            step: 5,
            unit: S::SettingsUnitPercent,
            zero: Some(S::SettingsChoiceLogOff),
            get: |a| i64::from(a.settings.opts.view_rules.pictures_min),
            set: |a, v| {
                a.settings.opts.view_rules.pictures_min = v as u8;
                a.refresh_view_rules();
            },
        },
    },
    choice(
        "layout.rule_pictures_layout",
        Page::Files,
        S::LayoutsRulesPictures,
        S::LayoutsRulesPicturesHelp,
        PICTURE_CHOICES,
        |a| pos(&PICTURE_LAYOUTS, &a.settings.opts.view_rules.pictures),
        |a, i| {
            a.settings.opts.view_rules.pictures = PICTURE_LAYOUTS[i];
            a.refresh_view_rules();
        },
    ),
    Setting {
        id: CACHE,
        page: Page::Data,
        title: S::OptionsTitleAssetCache,
        help: S::OptionsHelpAssetCache,
        kind: Kind::Number { min: super::THUMB_CACHE_MB.0 as i64, max: super::THUMB_CACHE_MB.2 as i64, step: 100, unit: S::SettingsUnitMb, zero: None, get: |a| a.prefs.thumb_cache_mb as i64, set: |a, v| a.prefs.thumb_cache_mb = v as u32 },
    },
    choice("files.thumbnails", Page::Data, S::OptionsTitleLoadThumbnails, S::OptionsHelpLoadThumbnails, THUMB_CHOICES, |a| a.thumbs_choice(), |a, i| a.set_thumbs_choice(i)),
    choice("general.recents", Page::Data, S::OptionsTitleStoreRecents, S::OptionsHelpStoreRecents, RECENT_CHOICES, |a| pos(&RECENTS, &a.settings.opts.recents), |a, i| a.settings.opts.recents = RECENTS[i]),
    toggle("appearance.tooltips", Page::Data, S::OptionsTitleTooltips, S::OptionsHelpTooltips, |a| a.tooltips, |a, on| a.set_tooltips(on)),
    toggle("files.auto_sizes", Page::Data, S::OptionsTitleFolderSizes, S::OptionsHelpFolderSizes, |a| a.prefs.auto_sizes, |a, on| a.set_pref(|p| &mut p.auto_sizes, on)),
    toggle("files.count_folders", Page::Data, S::OptionsTitleCountFolders, S::OptionsHelpCountFolders, |a| a.prefs.count_folders, |a, on| a.set_pref(|p| &mut p.count_folders, on)),
    toggle("files.count_files", Page::Data, S::OptionsTitleCountFiles, S::OptionsHelpCountFiles, |a| a.prefs.count_files, |a, on| a.set_pref(|p| &mut p.count_files, on)),
    toggle("files.sizes_ssd", Page::Data, S::OptionsTitleSizesSsd, S::OptionsHelpSizesSsd, |a| a.settings.opts.sizes_ssd, |a, on| a.set_sizes_allowed(0, on)),
    toggle("files.sizes_hdd", Page::Data, S::OptionsTitleSizesHdd, S::OptionsHelpSizesHdd, |a| a.settings.opts.sizes_hdd, |a, on| a.set_sizes_allowed(1, on)),
    toggle("files.sizes_network", Page::Data, S::OptionsTitleSizesNetwork, S::OptionsHelpSizesNetwork, |a| a.settings.opts.sizes_network, |a, on| a.set_sizes_allowed(2, on)),
    toggle("files.git_integration", Page::Data, S::GitCloneIntegration, S::GitCloneIntegrationHelp, |a| a.prefs.git_integration, |a, on| a.set_git_integration(on)),
    toggle("advanced.indexing", Page::Data, S::SettingsTitleAdvancedIndexing, S::SettingsHelpAdvancedIndexing, |a| a.indexing, |a, on| a.set_indexing(on)),
    Setting { id: "advanced.search_exclusions", page: Page::Data, title: S::SettingsTitleAdvancedSearchExclusions, help: S::SettingsHelpAdvancedSearchExclusions, kind: Kind::Paths(|a| a.search.exclusions.clone(), |a, paths| a.set_search_exclusions(paths)) },
    toggle("input.act_on_press", Page::Input, S::OptionsTitleActOnPress, S::OptionsHelpActOnPress, |a| a.settings.opts.act_on_press, |a, on| a.settings.opts.act_on_press = on),
    toggle(CHECKBOXES, Page::Input, S::OptionsTitleSelectionBoxes, S::OptionsHelpSelectionBoxes, |a| a.prefs.checkboxes, |a, on| a.set_pref(|p| &mut p.checkboxes, on)),
    toggle(
        "input.single_click",
        Page::Input,
        S::OptionsTitleSingleClick,
        S::OptionsHelpSingleClick,
        |a| a.single_click_files == ClickOpen::Always && a.single_click_folders == ClickOpen::Always,
        |a, on| {
            let mode = if on { ClickOpen::Always } else { ClickOpen::Never };
            (a.single_click_files, a.single_click_folders) = (mode, mode);
        },
    ),
    choice("files.single_click_files", Page::Input, S::SettingsTitleFilesSingleClickFiles, S::SettingsHelpFilesSingleClickFiles, CLICK_CHOICES, |a| pos(&CLICKS, &a.single_click_files), |a, i| a.single_click_files = CLICKS[i]),
    choice("files.single_click_folders", Page::Input, S::SettingsTitleFilesSingleClickFolders, S::SettingsHelpFilesSingleClickFolders, CLICK_CHOICES, |a| pos(&CLICKS, &a.single_click_folders), |a, i| a.single_click_folders = CLICKS[i]),
    choice("files.single_click_columns", Page::Input, S::SettingsTitleFilesSingleClickColumns, S::SettingsHelpFilesSingleClickColumns, CLICK_CHOICES, |a| pos(&CLICKS, &a.single_click_columns), |a, i| a.single_click_columns = CLICKS[i]),
    toggle("files.double_click_up", Page::Input, S::OptionsTitleDoubleClickUp, S::OptionsHelpDoubleClickUp, |a| a.double_click_up, |a, on| a.double_click_up = on),
    toggle("input.scroll_beyond", Page::Input, S::OptionsTitleScrollBeyond, S::OptionsHelpScrollBeyond, |a| a.settings.opts.scroll_beyond, |a, on| a.settings.opts.scroll_beyond = on),
    toggle("input.reverse_scroll", Page::Input, S::OptionsTitleReverseScroll, S::OptionsHelpReverseScroll, |a| a.settings.opts.reverse_scroll, |a, on| a.settings.opts.reverse_scroll = on),
    choice("input.char_key", Page::Input, S::OptionsTitleCharKey, S::OptionsHelpCharKey, CHAR_CHOICES, |a| pos(&CHARS, &a.settings.opts.char_key), |a, i| a.settings.opts.char_key = CHARS[i]),
    toggle("files.hover_select", Page::Input, S::SettingsTitleFilesHoverSelect, S::SettingsHelpFilesHoverSelect, |a| a.prefs.hover_select, |a, on| a.set_pref(|p| &mut p.hover_select, on)),
    Setting {
        id: "files.spring_delay",
        page: Page::Input,
        title: S::SettingsTitleFilesSpringDelay,
        help: S::SettingsHelpFilesSpringDelay,
        kind: Kind::Number { min: 0, max: super::SPRING_DELAY_MAX_MS as i64, step: 100, unit: S::SettingsUnitMs, zero: Some(S::SettingsChoiceSpringOff), get: |a| a.spring_delay_ms as i64, set: |a, v| a.spring_delay_ms = v as u32 },
    },
    toggle("files.folders_in_new_tab", Page::Input, S::SettingsTitleFilesFoldersInNewTab, S::SettingsHelpFilesFoldersInNewTab, |a| a.folders_in_new_tab, |a, on| a.folders_in_new_tab = on),
    toggle("files.select_previous", Page::Input, S::SettingsTitleFilesSelectPrevious, S::SettingsHelpFilesSelectPrevious, |a| a.select_previous, |a, on| a.select_previous = on),
    toggle("general.smooth_scroll", Page::Input, S::SettingsTitleGeneralSmoothScroll, S::SettingsHelpGeneralSmoothScroll, |a| a.smooth_scroll, |a, on| a.smooth_scroll = on),
    toggle("general.tab_wheel_reversed", Page::Input, S::SettingsTitleGeneralTabWheelReversed, S::SettingsHelpGeneralTabWheelReversed, |a| a.tab_wheel_reversed, |a, on| a.tab_wheel_reversed = on),
    toggle(
        "general.mru_tabs",
        Page::Input,
        S::SettingsTitleGeneralMruTabs,
        S::SettingsHelpGeneralMruTabs,
        |a| a.mru_tabs,
        |a, on| {
            a.finish_tab_cycle();
            a.mru_tabs = on;
        },
    ),
    Setting { id: "files.saved_filters", page: Page::Input, title: S::ActionsFilterSaved, help: S::DescribeFilterSaved, kind: Kind::Strings(|a| a.settings.saved_filters.clone(), |a, v| a.set_saved_filters(v)) },
    choice("windows.inspector_layout", Page::Windows, S::OptionsTitleInspectorLayout, S::OptionsHelpInspectorLayout, INSPECTOR_CHOICES, |a| pos(&INSPECTORS, &a.settings.opts.inspector_at), |a, i| a.settings.opts.inspector_at = INSPECTORS[i]),
    choice("windows.inspector_view", Page::Windows, S::PreviewViewTitle, S::PreviewViewHelp, INSPECTOR_VIEWS, |a| usize::from(a.settings.opts.inspector_source), |a, i| a.set_inspector_source(i == 1)),
    choice("windows.svg_background", Page::Windows, S::PreviewSvgBackground, S::PreviewSvgBackgroundHelp, SVG_BACKGROUNDS, |a| a.settings.opts.svg_background as usize, |a, i| a.settings.opts.svg_background = crate::preview::SvgBackground::ALL[i]),
    choice(
        "general.startup",
        Page::Windows,
        S::OptionsTitleLoadOnStartup,
        S::OptionsHelpLoadOnStartup,
        STARTUP,
        |a| match a.startup {
            Startup::Continue => 0,
            Startup::NewTab => 1,
            Startup::Folders(_) => 2,
        },
        |a, i| a.set_startup(i),
    ),
    Setting { id: "general.startup_pages", page: Page::Windows, title: S::SettingsTitleGeneralStartupPages, help: S::SettingsHelpGeneralStartupPages, kind: Kind::Paths(|a| a.startup_pages.clone(), |a, v| a.set_startup_pages(v)) },
    choice("windows.new_tab", Page::Windows, S::OptionsTitleNewTabShow, S::OptionsHelpNewTabShow, NEW_TAB_CHOICES, |a| pos(&NEW_TABS, &a.settings.opts.new_tab), |a, i| a.settings.opts.new_tab = NEW_TABS[i]),
    toggle("general.open_in_running", Page::Windows, S::SettingsTitleGeneralOpenInRunning, S::SettingsHelpGeneralOpenInRunning, |a| a.open_target != OpenTarget::NewWindow, |a, on| a.open_target = if on { OpenTarget::NewTab } else { OpenTarget::NewWindow }),
    toggle("general.switch_to_new_tab", Page::Windows, S::SettingsTitleGeneralSwitchToNewTab, S::SettingsHelpGeneralSwitchToNewTab, |a| a.switch_to_new_tab, |a, on| a.switch_to_new_tab = on),
    toggle("general.home_quick_access", Page::Windows, S::SettingsTitleGeneralHomeQuickAccess, S::SettingsHelpGeneralHomeQuickAccess, |a| a.widget_shown(Widget::QuickAccess), |a, on| set_widget(a, Widget::QuickAccess, on)),
    toggle("general.home_drives", Page::Windows, S::SettingsTitleGeneralHomeDrives, S::SettingsHelpGeneralHomeDrives, |a| a.widget_shown(Widget::Drives), |a, on| set_widget(a, Widget::Drives, on)),
    toggle("general.home_tags", Page::Windows, S::SettingsTitleGeneralHomeTags, S::SettingsHelpGeneralHomeTags, |a| a.widget_shown(Widget::Tags), |a, on| set_widget(a, Widget::Tags, on)),
    toggle("general.home_recent", Page::Windows, S::SettingsTitleGeneralHomeRecent, S::SettingsHelpGeneralHomeRecent, |a| a.widget_shown(Widget::Recent), |a, on| set_widget(a, Widget::Recent, on)),
    toggle(BACKGROUND, Page::Windows, S::BackgroundTitle, S::BackgroundHelp, |a| a.settings.background, |a, on| a.settings.background = on),
    toggle(DEFAULT_MANAGER, Page::Advanced, S::SettingsTitleAdvancedDefaultManager, S::SettingsHelpAdvancedDefaultManager, |a| a.default_manager, |a, on| a.default_manager = on),
    toggle(QUICK_ACCESS_SYNC, Page::Advanced, S::SettingsTitleAdvancedQuickAccessSync, S::SettingsHelpAdvancedQuickAccessSync, |a| a.quick_access_sync, |a, on| a.quick_access_sync = on),
    choice(LOG_LEVEL, Page::Advanced, S::SettingsTitleAdvancedLogLevel, S::SettingsHelpAdvancedLogLevel, LOG_CHOICES, |a| a.log_level, |a, i| a.log_level = i),
    toggle(PORTAL_PICKER, Page::Advanced, S::PickPortalTitle, S::PickPortalHelp, |a| a.settings.portal_picker, |a, on| a.settings.portal_picker = on),
    toggle(CHECK_UPDATES, Page::About, S::SettingsTitleUpdatesCheckOnStart, S::SettingsHelpUpdatesCheckOnStart, |a| a.updates.on_start, |a, on| a.updates.on_start = on),
    Setting { id: "updates.skipped", page: Page::About, title: S::SettingsTitleUpdatesSkipped, help: S::SettingsHelpUpdatesSkipped, kind: Kind::Strings(|a| a.updates.skipped.clone(), |a, v| a.updates.skipped = v) },
    Setting { id: "keys", page: Page::Advanced, title: S::SettingsTitleKeys, help: S::SettingsHelpKeys, kind: Kind::Keys(|a| a.settings.keymap.clone(), |a, k| a.set_keymap(k)) },
    Setting { id: "menu.pins_file", page: Page::Menu, title: S::OptionsTitlePinsFile, help: S::OptionsHelpPins, kind: Kind::Strings(|a| a.settings.opts.pins[0].clone(), |a, v| a.settings.opts.pins[0] = v) },
    Setting { id: "menu.pins_folder", page: Page::Menu, title: S::OptionsTitlePinsFolder, help: S::OptionsHelpPins, kind: Kind::Strings(|a| a.settings.opts.pins[1].clone(), |a, v| a.settings.opts.pins[1] = v) },
    Setting { id: "menu.pins_background", page: Page::Menu, title: S::OptionsTitlePinsBackground, help: S::OptionsHelpPins, kind: Kind::Strings(|a| a.settings.opts.pins[2].clone(), |a, v| a.settings.opts.pins[2] = v) },
    choice(MENU_KIND, Page::Menu, S::MenuEditorKindTitle, S::MenuEditorKindHelp, MENU_KINDS, |a| a.settings.opts.menu.kind, |a, i| a.settings.opts.menu.kind = i),
    menu_list("menu.hidden_file", |a| a.settings.opts.menu.hidden[0].clone(), |a, v| a.settings.opts.menu.hidden[0] = v),
    menu_list("menu.hidden_folder", |a| a.settings.opts.menu.hidden[1].clone(), |a, v| a.settings.opts.menu.hidden[1] = v),
    menu_list("menu.hidden_background", |a| a.settings.opts.menu.hidden[2].clone(), |a, v| a.settings.opts.menu.hidden[2] = v),
    menu_list("menu.order_file", |a| a.settings.opts.menu.order[0].clone(), |a, v| a.settings.opts.menu.order[0] = v),
    menu_list("menu.order_folder", |a| a.settings.opts.menu.order[1].clone(), |a, v| a.settings.opts.menu.order[1] = v),
    menu_list("menu.order_background", |a| a.settings.opts.menu.order[2].clone(), |a, v| a.settings.opts.menu.order[2] = v),
    menu_list("menu.seen_file", |a| a.settings.opts.menu.seen[0].clone(), |a, v| a.settings.opts.menu.seen[0] = v),
    menu_list("menu.seen_folder", |a| a.settings.opts.menu.seen[1].clone(), |a, v| a.settings.opts.menu.seen[1] = v),
    menu_list("menu.seen_background", |a| a.settings.opts.menu.seen[2].clone(), |a, v| a.settings.opts.menu.seen[2] = v),
    toggle("files.hide_companions", Page::Files, S::CompanionsHide, S::CompanionsHelp, |a| a.settings.hide_companions, |a, on| a.set_companions(on)),
    toggle("files.portable_ads", Page::Files, S::PortableMetaAds, S::PortableMetaAdsHelp, |a| a.settings.metadata_ads, |a, on| a.set_metadata_ads(on)),
    Setting { id: "menu.custom", page: Page::Menu, title: S::UserMenuGroup, help: S::UserMenuHelp, kind: Kind::Menu(|a| a.settings.opts.user_menu.clone(), |a, v| a.settings.opts.user_menu = v) },
    toggle(AUTOSTART, Page::Advanced, S::SettingsPageSystemAutostart, S::SettingsPageSystemAutostartHelp, |a| a.autostart, |a, on| a.autostart = on),
    toggle(PROTOCOL_LINKS, Page::Advanced, S::SettingsPageSystemProtocol, S::SettingsPageSystemProtocolHelp, |a| a.protocol_links, |a, on| a.protocol_links = on),
];

impl Setting {
    pub fn offered(&self, caps: crate::caps::Caps) -> bool {
        if caps.unix_paths {
            !WINDOWS_ONLY.contains(&self.id)
        } else {
            !LINUX_ONLY.contains(&self.id)
        }
    }

    pub(super) fn displayed(&self, a: &App) -> Value {
        if !a.tags_enabled() {
            match self.id {
                "general.menu_tags" => return Value::Bool(false),
                "layout.default_sort" if a.prefs.defaults.sort.field == SortField::Tag => return Value::Choice(0),
                "layout.default_group" if a.prefs.defaults.group.field == GroupField::Tag => return Value::Choice(0),
                _ => {}
            }
        }
        self.get(a)
    }

    pub fn enabled(&self, a: &App) -> bool {
        self.id != LONG_PATHS
            && (a.tags_enabled() || self.id != "general.menu_tags")
            && (a.builtin_archives || !NEEDS_BUILTIN_ARCHIVES.contains(&self.id))
            && (self.id != WINDOW_TITLE || a.server_frames != Some(false))
            && (!a.about.system_integration_unavailable || !matches!(self.id, AUTOSTART | PROTOCOL_LINKS))
            && (self.id != BACKGROUND || !a.caps.unix_paths || a.tray_available || a.settings.background)
    }

    pub fn get(&self, a: &App) -> Value {
        match self.kind {
            Kind::Toggle(get, _) => Value::Bool(get(a)),
            Kind::Choice(_, get, _) => Value::Choice(get(a)),
            Kind::Number { get, .. } => Value::Number(get(a)),
            Kind::Paths(get, _) => Value::Paths(get(a)),
            Kind::Text(get, _) | Kind::Pick(_, get, _) => Value::Text(get(a)),
            Kind::Keys(get, _) => Value::Keys(get(a)),
            Kind::Strings(get, _) => Value::Strings(get(a)),
            Kind::Menu(get, _) => Value::Menu(get(a)),
        }
    }

    pub fn set(&self, a: &mut App, v: Value) -> bool {
        match (self.kind, v) {
            (Kind::Toggle(_, set), Value::Bool(b)) => set(a, b),
            (Kind::Choice(c, _, set), Value::Choice(i)) if i < c.len() => set(a, i),
            (Kind::Number { min, max, set, .. }, Value::Number(n)) if (min..=max).contains(&n) => set(a, n),
            (Kind::Paths(_, set), Value::Paths(p)) if p.len() <= MAX_PATHS => set(a, p),
            (Kind::Text(_, set), Value::Text(t)) if t.len() <= MAX_TEXT => set(a, t),
            (Kind::Pick(picker, _, set), Value::Text(t)) if picker.accepts(&t) => set(a, t),
            (Kind::Keys(_, set), Value::Keys(k)) => set(a, k),
            (Kind::Strings(_, set), Value::Strings(v)) if v.len() <= MAX_STRINGS && v.iter().all(|t| t.len() <= MAX_TEXT) => set(a, v),
            (Kind::Menu(_, set), Value::Menu(v)) if v.len() <= user_menu::MAX_ENTRIES => set(a, v),
            _ => return false,
        }
        true
    }

    pub fn to_json(&self, v: &Value) -> Json {
        match (self.kind, v) {
            (_, Value::Bool(b)) => Json::Bool(*b),
            (Kind::Choice(c, ..), Value::Choice(i)) => Json::String(c.get(*i).map_or("", |c| c.0).to_owned()),
            (_, Value::Number(n)) => Json::from(*n),
            (_, Value::Paths(p)) => Json::Array(p.iter().map(|l| Json::String(path_text(l))).collect()),
            (_, Value::Text(t)) => Json::String(t.clone()),
            (_, Value::Choice(i)) => Json::from(*i),
            (_, Value::Keys(k)) => k.to_json(),
            (_, Value::Strings(v)) => Json::Array(v.iter().map(|t| Json::String(t.clone())).collect()),
            (_, Value::Menu(v)) => user_menu::to_json(v),
        }
    }

    pub fn from_json(&self, j: &Json) -> Option<Value> {
        match self.kind {
            Kind::Toggle(..) => j.as_bool().map(Value::Bool),
            Kind::Choice(c, ..) => {
                let key = j.as_bool().map_or(j.as_str(), |on| Some(if on { "always" } else { "never" }));
                c.iter().position(|(k, _)| Some(*k) == key).map(Value::Choice)
            }
            Kind::Number { min, max, .. } => j.as_i64().filter(|n| (min..=max).contains(n)).map(Value::Number),
            Kind::Paths(..) => {
                let items = j.as_array().filter(|a| a.len() <= MAX_PATHS)?;
                items.iter().map(|p| p.as_str().and_then(parse_path)).collect::<Option<Vec<_>>>().map(Value::Paths)
            }
            Kind::Text(..) => j.as_str().filter(|t| t.len() <= MAX_TEXT).map(|t| Value::Text(t.to_owned())),
            Kind::Pick(picker, ..) => j.as_str().filter(|t| picker.accepts(t)).map(|t| Value::Text(t.to_owned())),
            Kind::Keys(..) => keymap::parse(j).map(|(k, _)| Value::Keys(k)),
            Kind::Strings(..) => {
                let items = j.as_array().filter(|a| a.len() <= MAX_STRINGS)?;
                items.iter().map(|t| t.as_str().filter(|t| t.len() <= MAX_TEXT).map(str::to_owned)).collect::<Option<Vec<_>>>().map(Value::Strings)
            }
            Kind::Menu(..) => user_menu::from_json(j).map(Value::Menu),
        }
    }

    pub fn words(&self) -> String {
        let mut s = String::new();
        for l in i18n::search_langs() {
            let labels: Vec<S> = match self.kind {
                Kind::Choice(c, ..) => c.iter().map(|c| c.1).collect(),
                Kind::Pick(Picker::Color, ..) => crate::theme::PRESETS.iter().map(|p| p.label).collect(),
                _ => Vec::new(),
            };
            for k in [self.title, self.help, self.page.label()].into_iter().chain(labels) {
                s.push_str(k.in_lang(*l));
                s.push(' ');
            }
        }
        s.to_lowercase()
    }
}

pub fn path_text(l: &Location) -> String {
    match l.path().kind() {
        PathKind::Home => HOME_LABEL.to_owned(),
        PathKind::Computer => COMPUTER_LABEL.to_owned(),
        PathKind::RecycleBin => RECYCLE_BIN_LABEL.to_owned(),
        _ => l.address_text().into_owned(),
    }
}

pub fn parse_path(s: &str) -> Option<Location> {
    let s = s.trim();
    match s {
        "" => None,
        _ if is_label(s.as_bytes(), S::PathHome) => Some(Location::home_page()),
        _ => Location::parse(s),
    }
}

pub fn index(id: &str) -> Option<usize> {
    SETTINGS.iter().position(|s| s.id == id)
}

pub fn defaults() -> &'static [Value] {
    static DEFAULTS: OnceLock<Vec<Value>> = OnceLock::new();
    DEFAULTS.get_or_init(|| App::new(Persisted::default(), Vec::new(), 0, false, 1.0, (800, 600), Instant::now()).setting_values())
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc {
    pub values: Vec<(usize, Value)>,
    pub bad: Vec<usize>,
    pub unknown: Map<String, Json>,
    pub tags: Vec<Tag>,
    pub problems: Vec<String>,
    pub broken: bool,
    pub schema: u64,
}

impl Doc {
    pub fn newer(&self) -> bool {
        self.schema > SCHEMA
    }

    pub fn value(&self, id: &str) -> Option<&Value> {
        let i = index(id)?;
        self.values.iter().find(|(k, _)| *k == i).map(|(_, v)| v)
    }

    pub fn startup(&self) -> Option<Startup> {
        let pages = match self.value("general.startup_pages") {
            Some(Value::Paths(p)) => p.clone(),
            _ => Vec::new(),
        };
        match self.value("general.startup")? {
            Value::Choice(0) => Some(Startup::Continue),
            Value::Choice(1) => Some(Startup::NewTab),
            Value::Choice(_) => Some(Startup::Folders(pages)),
            _ => None,
        }
    }
}

fn parse_color(s: &str) -> Option<u32> {
    let hex = s.strip_prefix('#')?;
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok()).flatten()
}

pub fn parse(text: &str) -> Doc {
    let mut doc = Doc::default();
    let mut map = match serde_json::from_str::<Map<String, Json>>(text.trim_start_matches('\u{FEFF}')) {
        Ok(m) => m,
        Err(e) => {
            doc.broken = true;
            doc.problems.push(crate::tr_en!(S::ErrorsSettingsNotJson, error = e));
            return doc;
        }
    };
    doc.schema = map.remove(SCHEMA_KEY).and_then(|v| v.as_u64()).unwrap_or(SCHEMA);
    if doc.newer() {
        doc.problems.push(format!("the file was written by a newer Flit (schema {}, this one reads up to {SCHEMA}); it is used read-only", doc.schema));
    } else if migrate(&mut map, doc.schema, SCHEMA, &MIGRATIONS) {
        doc.schema = SCHEMA;
    }
    for (k, v) in map {
        if k == "tags" {
            let list = v.as_array().map(|a| a.iter().filter_map(|t| Some(Tag { name: t.get("name")?.as_str()?.to_owned(), color: parse_color(t.get("color")?.as_str()?)? })).collect::<Vec<_>>());
            match list {
                Some(tags) => doc.tags = tags,
                None => doc.problems.push(S::ErrorsSettingsTags.en().to_owned()),
            }
            continue;
        }
        match index(&k) {
            Some(i) => match SETTINGS[i].from_json(&v) {
                Some(value) => {
                    if let Value::Keys(_) = value {
                        doc.problems.extend(keymap::parse(&v).map(|(_, p)| p).unwrap_or_default());
                    }
                    doc.values.push((i, value));
                }
                None => {
                    doc.bad.push(i);
                    doc.problems.push(crate::tr_en!(S::ErrorsSettingsValue, key = k));
                }
            },
            None => {
                doc.unknown.insert(k, v);
            }
        }
    }
    doc
}

pub fn render(values: &[Value], unknown: &Map<String, Json>, tags: Option<&[Tag]>) -> String {
    let mut out = String::from("{\n");
    let mut put = |k: &str, v: &Json| {
        if out.len() > 2 {
            out.push_str(",\n");
        }
        out.push_str("  ");
        out.push_str(&Json::String(k.to_owned()).to_string());
        out.push_str(": ");
        match v {
            Json::Object(m) if !m.is_empty() => {
                out.push('{');
                for (n, (k, x)) in m.iter().enumerate() {
                    out.push_str(if n == 0 { "\n    " } else { ",\n    " });
                    out.push_str(&Json::String(k.clone()).to_string());
                    out.push_str(": ");
                    out.push_str(&x.to_string());
                }
                out.push_str("\n  }");
            }
            _ => out.push_str(&v.to_string()),
        }
    };
    for (s, v) in SETTINGS.iter().zip(values) {
        put(s.id, &s.to_json(v));
    }
    for (k, v) in unknown.iter().filter(|(k, _)| index(k).is_none() && *k != "tags" && *k != SCHEMA_KEY) {
        put(k, v);
    }
    put(SCHEMA_KEY, &Json::from(SCHEMA));
    if let Some(tags) = tags {
        let list = tags.iter().map(|t| serde_json::json!({ "name": t.name, "color": format!("#{:06X}", t.color & 0xFF_FFFF) })).collect();
        put("tags", &Json::Array(list));
    }
    out.push_str("\n}\n");
    out
}

impl App {
    pub fn keeps_recents(&self) -> bool {
        self.settings.opts.recents != super::options::Recents::Never
    }

    pub fn setting_values(&self) -> Vec<Value> {
        SETTINGS.iter().map(|s| s.get(self)).collect()
    }

    pub fn apply_settings(&mut self, values: &[(usize, Value)]) -> usize {
        let mut applied = 0;
        for (i, v) in values {
            let Some(s) = SETTINGS.get(*i) else { continue };
            if s.get(self) != *v && s.set(self, v.clone()) {
                applied += 1;
            }
        }
        self.group_folder_opening();
        self.layout();
        self.dirty = true;
        applied
    }

    pub fn apply_doc(&mut self, doc: &Doc) {
        let mut values = doc.values.clone();
        if !doc.bad.is_empty() {
            values.extend(doc.bad.iter().map(|&i| (i, defaults()[i].clone())));
        }
        self.apply_settings(&values);
        self.report_problems(&doc.problems);
    }

    pub(super) fn report_problems(&mut self, problems: &[String]) {
        match problems {
            [] => {}
            [one] => self.status_error(one),
            [first, rest @ ..] => self.status_error(crate::trn!(P::SettingsStatusMoreProblems, rest.len(), first = i18n::localize(first))),
        }
    }

    pub fn reset_settings(&mut self) {
        let values: Vec<(usize, Value)> = defaults().iter().cloned().enumerate().collect();
        self.apply_settings(&values);
        self.status(S::SettingsStatusReset.t());
    }

    pub fn export_text(&self) -> String {
        render(&self.setting_values(), &Map::new(), Some(&self.tags().defs))
    }

    pub(super) fn imported(&self, applied: usize, tagged: usize) -> String {
        crate::tr!(S::SettingsStatusImported, settings = crate::trn!(P::SettingsCountSettings, applied), tags = crate::trn!(P::SettingsCountTags, tagged))
    }

    fn set_language(&mut self, i: usize) {
        self.language = i;
        i18n::set_lang(language_of(i));
        self.relabel();
    }

    pub(super) fn relabel(&mut self) {
        let l = i18n::lang();
        if self.settings.shown_lang == l {
            return;
        }
        let old = std::mem::replace(&mut self.settings.shown_lang, l);
        for t in &mut self.tabs.items {
            if let Some(message) = &mut t.status {
                message.text = i18n::relocalize(&message.text, old).into_owned();
            }
        }
        self.relabel_form(old);
        self.nav.sidebar.rebuild();
        let title = if self.search.active { self.search_title() } else { self.window_title() };
        self.effects.push(Effect::Title(title));
        self.layout();
        self.dirty = true;
    }

    fn set_startup(&mut self, i: usize) {
        self.startup = match i {
            0 => Startup::Continue,
            1 => Startup::NewTab,
            _ => Startup::Folders(self.startup_pages.clone()),
        };
    }

    fn set_startup_pages(&mut self, pages: Vec<Location>) {
        if let Startup::Folders(p) = &mut self.startup {
            p.clone_from(&pages);
        }
        self.startup_pages = pages;
    }

    fn set_style(&mut self, f: impl FnOnce(&mut crate::fmt::Style)) {
        f(&mut self.style);
        self.dirty = true;
    }

    pub fn set_date_patterns(&mut self, date: String, time: String) {
        let system = (date, time);
        if self.style.system != system {
            self.style.system = system;
            self.dirty |= self.style.dates == DateFormat::System;
        }
    }

    pub fn set_clock(&mut self, ticks: i64) {
        let today = Some(crate::fmt::local_days(ticks, self.utc_offset_min));
        if self.style.today != today {
            self.style.today = today;
            self.dirty |= self.style.dates == DateFormat::Application;
        }
    }

    fn set_companions(&mut self, on: bool) {
        if self.settings.hide_companions == on {
            return;
        }
        self.settings.hide_companions = on;
        for k in 0..self.tabs.items.len() {
            self.sync_spec(k);
            self.resort(k);
        }
    }

    fn set_show_hidden(&mut self, on: bool) {
        self.show_hidden = on;
        for k in 0..self.tabs.items.len() {
            if self.tabs.items[k].view_spec.show_hidden != on {
                self.tabs.items[k].view_spec.show_hidden = on;
                self.resort(k);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/settings.rs"]
mod tests;
