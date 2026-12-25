pub(super) mod icon_picker;

use icon_picker::{icon_control, is_icon_file};
pub(super) use icon_picker::tile;
use super::archive::Kind;
use super::form::{Control, Form};
use super::menu::{Menu, MenuImage, MenuItem};
use super::palette::{Palette, Pick};
use super::settings_page::SettingPick;
use super::widgets::baseline;
use super::{App, IconKind, IconRequest};
use crate::cmdline::{self, Places};
use crate::i18n::{P, S};
use crate::path::FsPath;
use crate::provider::Launch;
use crate::render::Rect;
use crate::text::{FontStyle, Gfx, TextBackend};
use crate::theme::Theme;
use serde_json::{Map, Value as Json};

pub const MAX_ENTRIES: usize = 64;
const MAX_TEXT: usize = 4096;
pub const ICON_FILES: [&str; 7] = ["ico", "exe", "dll", "lnk", "icl", "cpl", "msc"];
const NAME: usize = 0;
const ICON: usize = 1;
const COMMAND: usize = 2;
const PLACE: usize = 3;
const DESCRIPTION: usize = 4;
const SHORTCUT: usize = 5;
const NOTIFY: usize = 6;
const SELECTION: usize = 7;
const PATTERNS: usize = 8;
const CATEGORIES: usize = 9;
const SUB_PATTERNS: usize = 1;
const SUB_CATEGORIES: usize = 2;

pub const GLYPHS: [(&str, &str, S); 32] = [
    ("terminal", "\u{E756}", S::UserMenuGlyphTerminal),
    ("document", "\u{E7C3}", S::UserMenuGlyphDocument),
    ("text", "\u{E8A5}", S::UserMenuGlyphText),
    ("folder", "\u{E8B7}", S::UserMenuGlyphFolder),
    ("new_folder", "\u{E8F4}", S::UserMenuGlyphNewFolder),
    ("image", "\u{E8B9}", S::UserMenuGlyphImage),
    ("music", "\u{E8D6}", S::UserMenuGlyphMusic),
    ("video", "\u{E714}", S::UserMenuGlyphVideo),
    ("play", "\u{E768}", S::UserMenuGlyphPlay),
    ("copy", "\u{E8C8}", S::UserMenuGlyphCopy),
    ("rename", "\u{E8AC}", S::UserMenuGlyphRename),
    ("delete", "\u{E74D}", S::UserMenuGlyphDelete),
    ("link", "\u{E71B}", S::UserMenuGlyphLink),
    ("share", "\u{E72D}", S::UserMenuGlyphShare),
    ("search", "\u{E721}", S::UserMenuGlyphSearch),
    ("settings", "\u{E713}", S::UserMenuGlyphSettings),
    ("tag", "\u{E8EC}", S::UserMenuGlyphTag),
    ("box", "\u{E7B8}", S::UserMenuGlyphBox),
    ("drive", "\u{EDA2}", S::UserMenuGlyphDrive),
    ("info", "\u{E946}", S::UserMenuGlyphInfo),
    ("home", "\u{E80F}", S::UserMenuGlyphHome),
    ("desktop", "\u{E7F4}", S::UserMenuGlyphDesktop),
    ("download", "\u{E896}", S::UserMenuGlyphDownload),
    ("refresh", "\u{E72C}", S::UserMenuGlyphRefresh),
    ("eye", "\u{E890}", S::UserMenuGlyphEye),
    ("filter", "\u{E71C}", S::UserMenuGlyphFilter),
    ("grid", "\u{E8A9}", S::UserMenuGlyphGrid),
    ("list", "\u{E8FD}", S::UserMenuGlyphList),
    ("library", "\u{E8F1}", S::UserMenuGlyphLibrary),
    ("history", "\u{E81C}", S::UserMenuGlyphHistory),
    ("pin", "\u{E718}", S::UserMenuGlyphPin),
    ("arrow", "\u{E72A}", S::UserMenuGlyphArrow),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserEntry {
    pub name: String,
    pub icon: String,
    pub command: String,
    pub required_ext: String,
    pub submenu: Option<Vec<UserEntry>>,
    pub description: String,
    pub shortcut: String,
    pub startup_notify: bool,
    pub patterns: String,
    pub selection: usize,
    pub categories: Vec<String>,
}

impl Default for UserEntry {
    fn default() -> Self {
        Self {
            name: String::new(),
            icon: String::new(),
            command: String::new(),
            required_ext: String::new(),
            submenu: None,
            description: String::new(),
            shortcut: String::new(),
            startup_notify: false,
            patterns: String::new(),
            selection: 0,
            categories: CATEGORY_IDS[..6].iter().map(|c| (*c).to_owned()).collect(),
        }
    }
}

pub fn action_chord(text: &str) -> Option<super::actions::Chord> {
    let c = super::keymap::parse_chord(text)?;
    (c.mods.ctrl || c.mods.alt || matches!(c.key, crate::input::Key::F(_))).then_some(c)
}

pub fn glyph(icon: &str) -> Option<&'static str> {
    GLYPHS.iter().find(|g| g.0 == icon).map(|g| g.1)
}

fn ext_of(name: &[u8]) -> String {
    let dot = name.iter().rposition(|&b| b == b'.').filter(|&i| i > 0);
    dot.map(|i| String::from_utf8_lossy(&name[i + 1..]).to_lowercase()).unwrap_or_default()
}

const CATEGORY_IDS: [&str; 7] = ["folder", "audio", "video", "image", "text", "other", "background"];

fn category(dir: bool, name: &[u8]) -> &'static str {
    use crate::preview::{is_picture, kind_of, Kind};
    if dir {
        "folder"
    } else if is_picture(ext_of(name).as_bytes()) {
        "image"
    } else {
        match kind_of(name) {
            Kind::Audio => "audio",
            Kind::Video => "video",
            Kind::Text | Kind::Code(_) | Kind::Markdown | Kind::Rtf => "text",
            _ => "other",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PatternChar {
    Literal(char),
    Star,
    Any,
}

enum Filter {
    Ext(String),
    Name { glob: Vec<PatternChar>, folder: bool },
}

impl Filter {
    fn parse(mut glob: Vec<PatternChar>, quoted: bool, folder: bool) -> Option<Self> {
        if folder {
            glob.pop();
            if glob.is_empty() {
                glob.push(PatternChar::Star);
            }
            return Some(Self::Name { glob, folder });
        }
        if glob.is_empty() {
            return None;
        }
        let literal = |chars: &[PatternChar]| {
            chars
                .iter()
                .map(|c| match c {
                    PatternChar::Literal(c) => Some(*c),
                    _ => None,
                })
                .collect::<Option<String>>()
        };
        if !quoted {
            if let Some(ext) = literal(&glob) {
                let ext = ext.trim_start_matches('.');
                return (!ext.is_empty()).then(|| Self::Ext(ext.to_owned()));
            }
        }
        Some(Self::Name { folder, glob })
    }

    fn old_glob(&self) -> String {
        match self {
            Self::Ext(ext) => format!("*.{ext}"),
            Self::Name { glob, .. } => glob
                .iter()
                .map(|c| match c {
                    PatternChar::Literal(c) => *c,
                    PatternChar::Star => '*',
                    PatternChar::Any => '?',
                })
                .collect(),
        }
    }

    fn matches(&self, dir: bool, name: &[u8], ext: &str) -> bool {
        match self {
            Self::Ext(value) if value.contains('.') => {
                let name = String::from_utf8_lossy(name).to_lowercase();
                !dir && name.strip_suffix(value).and_then(|n| n.strip_suffix('.')).is_some_and(|stem| !stem.is_empty())
            }
            Self::Ext(value) => !dir && ext == value,
            Self::Name { glob, folder } => (!*folder || dir) && pattern_matches(glob, name),
        }
    }
}

fn filters(text: &str) -> Vec<Filter> {
    let mut list = Vec::new();
    let mut word = Vec::new();
    let (mut quoted, mut had_quotes, mut folder) = (false, false, false);
    let lower = text.to_lowercase();
    let mut chars = lower.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            had_quotes = true;
            if quoted && chars.next_if_eq(&'"').is_some() {
                word.push(PatternChar::Literal('"'));
                folder = false;
            } else {
                quoted = !quoted;
            }
        } else if !quoted && (c.is_whitespace() || matches!(c, ',' | ';')) {
            list.extend(Filter::parse(std::mem::take(&mut word), had_quotes, folder));
            (had_quotes, folder) = (false, false);
        } else {
            folder = !quoted && c == '/';
            word.push(match (quoted, c) {
                (false, '*') => PatternChar::Star,
                (false, '?') => PatternChar::Any,
                _ => PatternChar::Literal(c),
            });
        }
    }
    list.extend(Filter::parse(word, had_quotes, folder));
    list
}

fn pattern_matches(p: &[PatternChar], name: &[u8]) -> bool {
    let n: Vec<char> = String::from_utf8_lossy(name).to_lowercase().chars().collect();
    let (mut pi, mut ni, mut star) = (0, 0, None);
    while ni < n.len() {
        match p.get(pi) {
            Some(PatternChar::Star) => {
                star = Some((pi, ni));
                pi += 1;
            }
            Some(PatternChar::Any) => {
                pi += 1;
                ni += 1;
            }
            Some(PatternChar::Literal(c)) if *c == n[ni] => {
                pi += 1;
                ni += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    let next = sn + 1;
                    star = Some((sp, next));
                    pi = sp + 1;
                    ni = next;
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|c| *c == PatternChar::Star)
}

fn old_exts(text: &str) -> Vec<String> {
    text.split([' ', ',', ';']).map(|e| e.trim().trim_start_matches('.').to_lowercase()).filter(|e| !e.is_empty()).collect()
}

fn quote_name(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn old_glob(glob: &str) -> String {
    if !glob.contains(['?', '*']) {
        return quote_name(glob);
    }
    let mut result = String::new();
    let mut start = 0;
    for (i, c) in glob.char_indices().filter(|(_, c)| matches!(c, '?' | '*')).chain(std::iter::once((glob.len(), '\0'))) {
        let part = &glob[start..i];
        if part.contains([',', '"']) || part.chars().any(char::is_whitespace) || part.ends_with('/') {
            result.push_str(&quote_name(part));
        } else {
            result.push_str(part);
        }
        if i < glob.len() {
            result.push(c);
            start = i + 1;
        }
    }
    result
}

fn migrate_patterns(ext: &str, globs: &str, folders: bool) -> (String, String) {
    let mut exts = old_exts(ext);
    let patterns = globs.split(';').map(str::trim).filter(|s| !s.is_empty()).map(old_glob).collect::<Vec<_>>().join(", ");
    if exts.is_empty() {
        return (patterns, String::new());
    }
    if !patterns.is_empty() || exts.iter().any(|e| e.contains(['.', '"', '?', '*', '/']) || e.chars().any(char::is_whitespace)) {
        return (patterns, ext.to_owned());
    }
    if folders {
        exts.push("*/".into());
    }
    (exts.join(", "), String::new())
}

fn old_categories(shown: &[&str], categories: &[String]) -> Vec<String> {
    let allowed = |c: &str| match c {
        "background" => false,
        "folder" => shown.contains(&"folders"),
        c if CATEGORY_IDS[1..6].contains(&c) => shown.contains(&"files"),
        _ => true,
    };
    let mut result: Vec<String> = if categories.is_empty() { CATEGORY_IDS[..6].iter().filter(|c| allowed(c)).map(|&c| c.to_owned()).collect() } else { categories.iter().filter(|c| allowed(c)).cloned().collect() };
    if shown.contains(&"background") {
        result.push("background".into());
    }
    result
}

impl UserEntry {
    pub fn wants(&self, items: Option<&[(bool, &[u8])]>) -> bool {
        let shows = |id: &str| self.categories.iter().any(|c| c == id);
        let Some(items) = items else { return shows("background") };
        if (self.selection == 1 && items.len() != 1) || (self.selection == 2 && items.len() < 2) {
            return false;
        }
        let exts = old_exts(&self.required_ext);
        let patterns = filters(&self.patterns);
        !items.is_empty()
            && items.iter().all(|&(dir, name)| {
                let ext = ext_of(name);
                shows(category(dir, name)) && (dir || exts.is_empty() || exts.contains(&ext)) && (patterns.is_empty() || patterns.iter().any(|p| p.matches(dir, name, &ext)))
            })
    }

    fn image(&self) -> Option<MenuImage> {
        if self.icon.is_empty() || glyph(&self.icon).is_some() {
            return None;
        }
        FsPath::parse(&self.icon).map(MenuImage::File)
    }

    pub fn to_json(&self) -> Json {
        let mut m = Map::new();
        m.insert("name".into(), Json::String(self.name.clone()));
        if !self.icon.is_empty() {
            m.insert("icon".into(), Json::String(self.icon.clone()));
        }
        match &self.submenu {
            Some(items) => m.insert("items".into(), Json::Array(items.iter().map(UserEntry::to_json).collect())),
            None => {
                m.insert("percent".into(), Json::Bool(true));
                m.insert("command".into(), Json::String(self.command.clone()))
            }
        };
        let folders = self.categories.iter().any(|c| c == "folder");
        let files = self.categories.iter().any(|c| CATEGORY_IDS[1..6].contains(&c.as_str()));
        let background = self.categories.iter().any(|c| c == "background");
        let shown: Vec<_> = [("files", files), ("folders", folders), ("background", background)].into_iter().filter_map(|(id, on)| on.then_some(id)).collect();
        m.insert("show".into(), Json::from(shown.clone()));
        if old_categories(&shown, &[]) != self.categories {
            let cats: Vec<_> = self.categories.iter().filter(|c| *c != "background").cloned().collect();
            if old_categories(&shown, &cats) != self.categories {
                m.insert("file_categories".into(), Json::from(self.categories.clone()));
            }
            m.insert("categories".into(), Json::from(cats));
        }
        let rules = filters(&self.patterns);
        let only_exts = rules.iter().all(|r| matches!(r, Filter::Ext(_)) || matches!(r, Filter::Name { glob, folder: true } if glob == &[PatternChar::Star]));
        let (extensions, globs) = if self.required_ext.is_empty() && only_exts {
            (rules.iter().filter_map(|f| if let Filter::Ext(e) = f { Some(e.as_str()) } else { None }).collect::<Vec<_>>().join(" "), String::new())
        } else {
            (self.required_ext.clone(), rules.iter().map(Filter::old_glob).collect::<Vec<_>>().join("; "))
        };
        let migrated = migrate_patterns(&extensions, &globs, folders);
        if migrated.0 != self.patterns || migrated.1 != self.required_ext || globs.len() > MAX_TEXT || extensions.len() > MAX_TEXT {
            m.insert("file_patterns".into(), Json::String(self.patterns.clone()));
            if !self.required_ext.is_empty() {
                m.insert("required_extensions".into(), Json::String(self.required_ext.clone()));
            }
        }
        for (key, value) in [("description", &self.description), ("shortcut", &self.shortcut), ("extensions", &extensions), ("patterns", &globs)] {
            if !value.is_empty() {
                m.insert(key.into(), Json::String(value.clone()));
            }
        }
        if self.startup_notify {
            m.insert("startup_notify".into(), Json::Bool(true));
        }
        if self.selection != 0 {
            m.insert("selection".into(), Json::from(self.selection));
        }
        Json::Object(m)
    }

    fn from_json(j: &Json, nested: bool) -> Option<Self> {
        let o = j.as_object()?;
        let text = |k: &str| match o.get(k) {
            None => Some(String::new()),
            Some(v) => v.as_str().filter(|t| t.len() <= MAX_TEXT).map(str::to_owned),
        };
        let shown: Vec<&str> = match o.get("show") {
            None => vec!["files", "folders"],
            Some(v) => v.as_array()?.iter().map(Json::as_str).collect::<Option<_>>()?,
        };
        let submenu = match o.get("items") {
            Some(_) if nested => return None,
            Some(v) => Some(v.as_array().filter(|a| a.len() <= MAX_ENTRIES)?.iter().map(|c| UserEntry::from_json(c, true)).collect::<Option<Vec<_>>>()?),
            None => None,
        };
        let command = text("command")?;
        let percent = o.get("percent").map_or(Some(false), Json::as_bool)?;
        let categories = |key| o.get(key).and_then(Json::as_array).map(|a| a.iter().filter_map(|c| c.as_str().filter(|s| !s.is_empty() && s.len() <= MAX_TEXT)).map(str::to_owned).collect::<Vec<_>>());
        let categories = categories("file_categories").unwrap_or_else(|| old_categories(&shown, &categories("categories").unwrap_or_default()));
        let (patterns, required_ext) = match o.get("file_patterns") {
            Some(p) => (p.as_str().filter(|s| s.len() <= MAX_TEXT * 4)?.to_owned(), text("required_extensions")?),
            None => migrate_patterns(&text("extensions")?, &text("patterns")?, categories.iter().any(|c| c == "folder")),
        };
        let mut e = UserEntry {
            name: text("name")?,
            icon: text("icon")?,
            command: if percent { command } else { command.replace('%', "%%") },
            required_ext,
            submenu,
            description: text("description")?,
            shortcut: text("shortcut")?,
            patterns,
            startup_notify: o.get("startup_notify").and_then(Json::as_bool).unwrap_or(false),
            selection: o.get("selection").and_then(Json::as_u64).filter(|&s| s <= 2).map_or(0, |s| s as usize),
            categories,
        };
        if action_chord(&e.shortcut).is_none() {
            e.shortcut.clear();
        }
        (!e.name.trim().is_empty() && (e.submenu.is_some() || !e.command.trim().is_empty())).then_some(e)
    }
}

pub fn to_json(list: &[UserEntry]) -> Json {
    Json::Array(list.iter().map(UserEntry::to_json).collect())
}

pub fn from_json(j: &Json) -> Option<Vec<UserEntry>> {
    j.as_array().filter(|a| a.len() <= MAX_ENTRIES)?.iter().map(|e| UserEntry::from_json(e, false)).collect()
}

pub fn image_request(image: &MenuImage, px: u32) -> Option<IconRequest> {
    let (path, kind) = match image {
        MenuImage::File(path) if ICON_FILES.contains(&ext_of(path.file_name()).as_str()) => (path, IconKind::File),
        MenuImage::File(path) => (path, IconKind::Thumbnail),
        MenuImage::Type(path) => (path, IconKind::Type),
        MenuImage::Pixels { .. } => return None,
    };
    Some(IconRequest { key: image.key(px), kind, path: path.clone(), size: px, gen: 0, row: 0 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EntryAt {
    pub top: usize,
    pub child: Option<usize>,
}

impl App {
    fn user_actions(&self) -> impl Iterator<Item = (EntryAt, Option<&UserEntry>, &UserEntry)> {
        self.settings.opts.user_menu.iter().enumerate().flat_map(|(top, e)| match &e.submenu {
            Some(items) => items.iter().enumerate().map(|(child, c)| (EntryAt { top, child: Some(child) }, Some(e), c)).collect::<Vec<_>>(),
            None => vec![(EntryAt { top, child: None }, None, e)],
        })
    }

    pub(super) fn user_shortcut(&mut self, key: crate::input::Key, mods: crate::input::Mods) -> bool {
        let pressed = super::actions::Chord { key, mods };
        let matching: Vec<_> = self.user_actions().filter(|(_, _, e)| !e.shortcut.is_empty() && action_chord(&e.shortcut) == Some(pressed)).map(|(_, parent, e)| (parent, e)).collect();
        if matching.is_empty() || self.archive_view().is_some() {
            return false;
        }
        let t = self.tab();
        let (Some(v), Some(dir)) = (&t.view, t.view_loc.to_windows()) else { return false };
        let ids: Vec<_> = v.selected().collect();
        let listing = v.listing();
        let kinds: Vec<_> = ids.iter().map(|&i| (listing.entries[i as usize].is_dir(), listing.name(i))).collect();
        let target = (!ids.is_empty()).then_some(kinds.as_slice());
        let Some(entry) = matching.into_iter().find(|(parent, e)| parent.is_none_or(|p| p.wants(target)) && e.wants(target)).map(|(_, e)| e) else { return false };
        let Ok(paths) = self.item_paths(&ids) else { return false };
        let shown: Vec<_> = paths.iter().map(|p| p.display().into_owned()).collect();
        let here = dir.display().into_owned();
        let Some(launch) = entry_launch(entry, &Places { items: &shown, dir: &here }, &paths, &dir) else { return false };
        self.launch(launch);
        true
    }

    pub(super) fn user_entries(&self, m: &mut Menu, on_items: bool) {
        let list = &self.settings.opts.user_menu;
        let t = self.tab();
        let (Some(v), Some(dir)) = (&t.view, t.view_loc.to_windows()) else { return };
        if list.is_empty() || self.archive_view().is_some() {
            return;
        }
        let ids: Vec<u32> = if on_items { v.selected().collect() } else { Vec::new() };
        let Ok(paths) = self.item_paths(&ids) else { return };
        let l = v.listing();
        let kinds: Vec<(bool, &[u8])> = ids.iter().map(|&i| (l.entries[i as usize].is_dir(), l.name(i))).collect();
        let shown: Vec<String> = paths.iter().map(|p| p.display().into_owned()).collect();
        let here = dir.display().into_owned();
        let places = Places { items: &shown, dir: &here };
        let target = on_items.then_some(kinds.as_slice());
        for e in list.iter().filter(|e| e.wants(target)) {
            match &e.submenu {
                Some(items) => m.submenu(&e.name, |m| items.iter().filter(|c| c.wants(target)).for_each(|c| push(m, c, &places, &paths, &dir))),
                None => push(m, e, &places, &paths, &dir),
            }
        }
    }

    pub(super) fn request_menu_images(&mut self, images: &[MenuImage], px: u32, has: impl Fn(u64) -> bool) {
        for r in images.iter().filter_map(|i| image_request(i, px)) {
            if !has(r.key) && !self.icons.contains_key(&r.key) {
                self.icons.insert(r.key, super::IconState::Pending);
                self.effects.push(super::Effect::Icon(r));
            }
        }
    }

    pub(super) fn user_lines(&self) -> Vec<EntryAt> {
        let mut out = Vec::new();
        for (top, e) in self.settings.opts.user_menu.iter().enumerate() {
            out.push(EntryAt { top, child: None });
            out.extend((0..e.submenu.as_ref().map_or(0, Vec::len)).map(|c| EntryAt { top, child: Some(c) }));
        }
        out
    }

    fn user_entry(&self, at: EntryAt) -> Option<&UserEntry> {
        let top = self.settings.opts.user_menu.get(at.top)?;
        match at.child {
            Some(c) => top.submenu.as_ref()?.get(c),
            None => Some(top),
        }
    }

    pub(super) fn user_entry_name(&self, at: EntryAt) -> &str {
        self.user_entry(at).map_or("", |e| e.name.as_str())
    }

    pub(super) fn user_line_text(&self, at: EntryAt) -> String {
        self.user_entry(at).map_or_else(String::new, |e| format!("entry {}{}", if at.child.is_some() { "  " } else { "" }, e.name))
    }

    pub(super) fn draw_user_line<B: TextBackend>(&self, g: &mut Gfx<B>, t: &Theme, r: Rect, at: EntryAt, fonts: (FontStyle, FontStyle, FontStyle)) {
        let Some(e) = self.user_entry(at) else { return };
        let (font, small, icons) = fonts;
        let s = |v: f32| (v * self.scale).round();
        let x = r.x + s(16.0) + if at.child.is_some() { s(22.0) } else { 0.0 };
        let icon = Rect::new(x, r.y + (r.h - s(20.0)) / 2.0, s(20.0), s(20.0));
        let drawn = e.image().is_some_and(|i| super::context::draw_image(g, &i, icon, self.scale, 0xFF));
        let glyph = match &e.submenu {
            Some(_) => Some("\u{E8B7}"),
            None => glyph(&e.icon),
        };
        if let (false, Some(gl)) = (drawn, glyph) {
            super::centered(g, icon, gl, icons, t.text_dim);
        }
        let tx = icon.right() + s(10.0);
        let (y, small_y) = (baseline(g, r, font), baseline(g, r, small));
        let w = g.text(tx, y, &e.name, font, t.text, s(240.0));
        let detail = match &e.submenu {
            Some(items) => S::UserMenuSubmenu.t().to_owned() + &format!(" \u{00B7} {}", items.len()),
            None if !e.description.is_empty() => e.description.clone(),
            None => e.command.clone(),
        };
        let room = r.right() - s(16.0) - 3.0 * (s(92.0) + s(8.0)) - (tx + w + s(14.0));
        g.text(tx + w + s(14.0), small_y, &detail, small, t.text_dim, room.max(0.0));
    }

    pub(super) fn request_user_line_images<B: TextBackend>(&mut self, g: &Gfx<B>) {
        let px = super::context::image_px(self.scale);
        let images: Vec<MenuImage> = self.settings.opts.user_menu.iter().flat_map(|e| std::iter::once(e).chain(e.submenu.iter().flatten())).filter_map(UserEntry::image).collect();
        self.request_menu_images(&images, px, |k| g.has_image(k));
    }

    pub(super) fn new_user_entry(&mut self, submenu: bool) {
        if self.settings.opts.user_menu.len() >= MAX_ENTRIES {
            return self.status_error(S::UserMenuTooMany.t());
        }
        self.open_user_form(None, submenu);
    }

    pub(super) fn edit_user_entry(&mut self, at: EntryAt) {
        let submenu = self.user_entry(at).is_some_and(|e| e.submenu.is_some());
        self.open_user_form(Some(at), submenu);
    }

    pub(super) fn ask_delete_user_entry(&mut self, at: EntryAt) {
        let Some((entry, n)) = self.user_entry(at).and_then(|e| Some((e.clone(), e.submenu.as_ref()?.len()))).filter(|&(_, n)| n > 0) else { return self.delete_user_entry(at) };
        let items = vec![(crate::tr!(S::UserMenuDeleteSubmenu, name = entry.name), crate::trn!(P::UserMenuDeleteCommands, n)), (S::SettingsPageDialogCancel.t().to_owned(), String::new())];
        self.open_pick(Palette::new(Pick::Setting(SettingPick::DeleteSubmenu(Box::new(entry))), items, ""));
    }

    pub(super) fn delete_user_submenu(&mut self, entry: &UserEntry) {
        if let Some(top) = self.settings.opts.user_menu.iter().position(|e| e == entry) {
            self.delete_user_entry(EntryAt { top, child: None });
        }
    }

    pub(super) fn delete_user_entry(&mut self, at: EntryAt) {
        let list = &mut self.settings.opts.user_menu;
        match at.child {
            Some(c) => {
                if let Some(items) = list.get_mut(at.top).and_then(|e| e.submenu.as_mut()).filter(|i| c < i.len()) {
                    items.remove(c);
                }
            }
            None if at.top < list.len() => {
                list.remove(at.top);
            }
            None => {}
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn raise_user_entry(&mut self, at: EntryAt) {
        let list = &mut self.settings.opts.user_menu;
        match at.child {
            Some(c) if c > 0 => {
                if let Some(items) = list.get_mut(at.top).and_then(|e| e.submenu.as_mut()).filter(|i| c < i.len()) {
                    items.swap(c - 1, c);
                }
            }
            None if at.top > 0 && at.top < list.len() => list.swap(at.top - 1, at.top),
            _ => {}
        }
        self.layout();
        self.dirty = true;
    }

    fn submenus(&self) -> Vec<usize> {
        self.settings.opts.user_menu.iter().enumerate().filter(|(_, e)| e.submenu.is_some()).map(|(k, _)| k).collect()
    }

    fn open_user_form(&mut self, at: Option<EntryAt>, submenu: bool) {
        let e = at.and_then(|a| self.user_entry(a)).cloned().unwrap_or_default();
        let mut controls = vec![Control::text(S::UserMenuName.t(), &e.name, S::UserMenuNameHint.t())];
        if !submenu {
            let mut places = vec![S::UserMenuTopLevel.t().to_owned()];
            let subs = self.submenus();
            places.extend(subs.iter().map(|&k| self.settings.opts.user_menu[k].name.clone()));
            let place = at.and_then(|a| a.child.and_then(|_| subs.iter().position(|&k| k == a.top))).map_or(0, |k| k + 1);
            controls.push(icon_control(&e.icon));
            controls.push(Control::text(S::UserMenuCommand.t(), &e.command, S::UserMenuCommandHint.t()).with_info(S::UserMenuPlaceholdersTitle, S::UserMenuPlaceholdersList));
            controls.push(Control::choice(S::UserMenuPlace.t(), places, place));
        }
        if !submenu {
            controls.push(Control::text(S::UserMenuDescription.t(), &e.description, ""));
            controls.push(Control::text(S::UserMenuShortcut.t(), &e.shortcut, "Ctrl+Shift+H"));
            controls.push(Control::check(S::UserMenuStartupNotify.t(), e.startup_notify));
            controls.push(Control::choice(S::UserMenuSelection.t(), vec![S::UserMenuAnySelection.t().into(), S::UserMenuSingleSelection.t().into(), S::UserMenuMultipleSelection.t().into()], e.selection));
        }
        controls.push(Control::text(S::UserMenuPatterns.t(), &e.patterns, S::UserMenuPatternsHint.t()));
        let labels = [S::UserMenuFolders, S::UserMenuAudio, S::UserMenuVideo, S::UserMenuImages, S::UserMenuText, S::UserMenuOther, S::UserMenuBackground];
        controls.push(Control::flags(S::UserMenuCategories.t(), labels.iter().zip(CATEGORY_IDS).map(|(label, id)| (label.t().to_owned(), e.categories.iter().any(|c| c == id))).collect()));
        let title = match (submenu, at.is_some()) {
            (true, _) => S::UserMenuSubmenuTitle.t(),
            (false, false) => S::UserMenuNewTitle.t(),
            (false, true) => S::UserMenuEditTitle.t(),
        };
        self.open_form(Form::new(Kind::UserMenu { at, submenu, checking: None }, title, controls, vec![S::UserMenuSave.t(), S::SettingsPageDialogCancel.t()]));
    }

    pub(super) fn submit_user_entry(&mut self, mut f: Form, image_checked: bool) -> Option<Form> {
        let Kind::UserMenu { at, submenu, .. } = f.kind else { return None };
        let name = f.text(NAME).trim().to_owned();
        if name.is_empty() {
            f.say(S::UserMenuNoName.t(), true);
            return Some(f);
        }
        let mut e = at.and_then(|a| self.user_entry(a)).cloned().unwrap_or_default();
        let (patterns, categories) = if submenu { (SUB_PATTERNS, SUB_CATEGORIES) } else { (PATTERNS, CATEGORIES) };
        let flags = f.flags(categories);
        if !flags.iter().any(|on| *on) {
            f.say(S::UserMenuNoCategories.t(), true);
            return Some(f);
        }
        let mut categories: Vec<_> = CATEGORY_IDS.iter().zip(flags).filter(|(_, on)| *on).map(|(id, _)| (*id).to_owned()).collect();
        categories.extend(e.categories.into_iter().filter(|id| !CATEGORY_IDS.contains(&id.as_str())));
        e.categories = categories;
        let patterns = f.text(patterns).trim();
        if e.patterns != patterns {
            e.required_ext.clear();
            e.patterns = patterns.to_owned();
        }
        e.name = name;
        let mut parent = None;
        if submenu {
            e.submenu.get_or_insert_with(Vec::new);
        } else {
            e.command = f.text(COMMAND).trim().to_owned();
            if cmdline::expand(&e.command, cmdline::POSIX, &Places { items: &[], dir: "." }).is_none() {
                f.say(S::UserMenuNoCommand.t(), true);
                return Some(f);
            }
            if cmdline::expand(&e.command, cmdline::POSIX, &Places { items: &["a".into(), "b".into()], dir: "." }).is_none() {
                f.say(S::UserMenuBadCommand.t(), true);
                return Some(f);
            }
            e.icon = f.picked(ICON).to_owned();
            parent = f.choice(PLACE).checked_sub(1).and_then(|k| self.submenus().get(k).copied());
            e.description = f.text(DESCRIPTION).trim().to_owned();
            e.shortcut = f.text(SHORTCUT).trim().to_owned();
            if !e.shortcut.is_empty() {
                let Some(chord) = action_chord(&e.shortcut) else {
                    f.say(S::UserMenuBadShortcut.t(), true);
                    return Some(f);
                };
                let builtin = self.settings.keymap.owner(chord).filter(|&i| self.supports(super::actions::ACTIONS[i].id)).map(|i| super::actions::ACTIONS[i].title.t().to_owned());
                let custom = || self.user_actions().find(|(other, _, o)| Some(*other) != at && action_chord(&o.shortcut) == Some(chord)).map(|(_, _, o)| o.name.clone());
                if let Some(command) = builtin.or_else(custom) {
                    f.say(crate::tr!(S::KeymapCaptureAlready, key = &e.shortcut, command = command), true);
                    return Some(f);
                }
            }
            e.startup_notify = f.checked(NOTIFY);
            e.selection = f.choice(SELECTION);
        }
        let same_parent = at.is_some_and(|a| a.child.map(|_| a.top) == parent);
        let destination_len = parent.and_then(|p| self.settings.opts.user_menu.get(p)).and_then(|p| p.submenu.as_ref()).map_or(self.settings.opts.user_menu.len(), Vec::len);
        if !same_parent && destination_len >= MAX_ENTRIES {
            f.say(S::UserMenuTooMany.t(), true);
            return Some(f);
        }
        if UserEntry::from_json(&e.to_json(), parent.is_some()).is_none() {
            f.say(S::UserMenuTooLong.t(), true);
            return Some(f);
        }
        if !submenu && !e.icon.is_empty() && glyph(&e.icon).is_none() && !image_checked {
            let Some(path) = FsPath::parse_exact(e.icon.as_bytes()).filter(is_icon_file) else {
                f.say(S::UserMenuBadImage.t(), true);
                return Some(f);
            };
            if let Kind::UserMenu { checking, .. } = &mut f.kind {
                if checking.is_none() {
                    let request = self.gen();
                    *checking = Some(request);
                    self.effects.push(super::Effect::Settings(super::SettingsCmd::CheckActionIcon { request, path }));
                }
            }
            return Some(f);
        }
        self.place_user_entry(at, parent, e);
        self.layout();
        self.dirty = true;
        None
    }

    fn place_user_entry(&mut self, at: Option<EntryAt>, parent: Option<usize>, e: UserEntry) {
        let list = &mut self.settings.opts.user_menu;
        let same = at.is_some_and(|a| a.child.map(|_| a.top) == parent);
        match at {
            Some(EntryAt { top, child: Some(c) }) if same => {
                if let Some(slot) = list.get_mut(top).and_then(|p| p.submenu.as_mut()).and_then(|i| i.get_mut(c)) {
                    *slot = e;
                }
                return;
            }
            Some(EntryAt { top, child: None }) if same => {
                if let Some(slot) = list.get_mut(top) {
                    *slot = e;
                }
                return;
            }
            Some(EntryAt { top, child: Some(c) }) => {
                if let Some(items) = list.get_mut(top).and_then(|p| p.submenu.as_mut()).filter(|i| c < i.len()) {
                    items.remove(c);
                }
            }
            Some(EntryAt { top, child: None }) if top < list.len() => {
                list.remove(top);
            }
            _ => {}
        }
        let removed_before = matches!(at, Some(EntryAt { top, child: None }) if parent.is_some_and(|p| top < p));
        match parent.map(|p| if removed_before { p - 1 } else { p }).and_then(|p| list.get_mut(p)).and_then(|p| p.submenu.as_mut()) {
            Some(items) => items.push(e),
            None => list.push(e),
        }
    }
}

fn entry_launch(e: &UserEntry, places: &Places, paths: &[FsPath], dir: &FsPath) -> Option<Launch> {
    let (program, args) = cmdline::expand_with_uris(&e.command, cmdline::POSIX, places, |i, _| cmdline::file_uri(paths.get(i).unwrap_or(dir).as_bytes()))?;
    let mut argv = vec![program];
    argv.extend(args);
    let env = vec![("FLIT_STARTUP_NOTIFY".to_owned(), if e.startup_notify { "1" } else { "0" }.to_owned())];
    Some(Launch::Command { runs: vec![(argv, env)], dir: Some(dir.clone()) })
}

fn push(m: &mut Menu, e: &UserEntry, places: &Places, paths: &[FsPath], dir: &FsPath) {
    let Some(launch) = entry_launch(e, places, paths, dir) else { return };
    m.user(&e.name, &e.shortcut, glyph(&e.icon).unwrap_or(""), e.image(), launch);
}

pub(super) fn file_images(items: &[MenuItem], out: &mut Vec<MenuImage>) {
    for i in items {
        match i {
            MenuItem::Command { image: Some(image @ (MenuImage::File(_) | MenuImage::Type(_))), .. } => out.push(image.clone()),
            MenuItem::Submenu { items, .. } => file_images(items, out),
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "../../test/ui/user_menu.rs"]
mod tests;
