use super::flow::Flow;
use super::layouts::{LayoutMode, Sizes};
use super::ops::TIMER_SLACK;
use super::sidebar::PlaceCmd;
use super::{centered, App, Column, Drag, Effect, Hit, MenuItem, ShellMenu, Tab, BIN_COLUMNS, COLUMNS, COMPUTER_COLUMNS, REPO_COLUMNS, G_CHEVRON, G_FOLDER, G_SORT_DOWN};
use super::menu::ColumnCmd;
use crate::fmt as format;
use crate::hash::{FxHashMap, FxHasher};
use crate::i18n::S;
use crate::input::{CursorIcon, MouseButton};
use crate::listing::{attr, FsError, FsErrorKind, Listing};
use crate::location::Location;
use crate::path::PathKind;
use crate::name;
use crate::provider::TabId;
use crate::recycle;
use crate::render::Rect;
use crate::sort::{self, Folders, GroupField, GroupSpec, SortField, SortSpec};
use crate::text::{FontFamily, FontStyle, Gfx, TextBackend};
use crate::theme::Theme;
use crate::view::{DirView, Group, Line};
use bumpalo::Bump;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt::Write as _;
use std::hash::Hasher;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const FOLDER_VIEWS_CAP: usize = 4096;
pub const MIN_COL_W: f32 = 40.0;
pub const MAX_COL_W: f32 = 600.0;
pub const MAX_NAME_W: f32 = 8000.0;
const HOVER_SELECT: Duration = Duration::from_millis(600);
const AUTOSCROLL_DEAD: f32 = 12.0;
const AUTOSCROLL_RATE: f32 = 8.0;
pub(super) const CHECK: f32 = 14.0;
const CHECK_IN: Duration = Duration::from_millis(140);
pub const THUMB_CACHE_MB: (u32, u32, u32) = (100, 500, 5000);
const SIZE_GROUPS: [S; 7] = [S::DetailsSizeGroupGigantic, S::DetailsSizeGroupHuge, S::DetailsSizeGroupLarge, S::DetailsSizeGroupMedium, S::DetailsSizeGroupSmall, S::DetailsSizeGroupTiny, S::DetailsSizeGroupEmpty];
const G_WARNING: &str = "\u{E7BA}";
const NEVER_SHOWN_EXTENSIONS: [&[u8]; 2] = [b"lnk", b"url"];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Columns {
    pub hidden: u8,
    pub widths: [f32; 7],
    #[serde(skip)]
    pub git: u8,
    #[serde(skip, default = "git_widths")]
    pub git_widths: [f32; 5],
    #[serde(skip, default = "extra_shown")]
    pub extra: u32,
    #[serde(skip, default = "extra_widths")]
    pub extra_widths: [f32; EXTRA],
    #[serde(skip, default = "column_order")]
    pub order: [u8; ORDERED],
}

pub const GIT_WIDTHS: [f32; 5] = [100.0, 260.0, 140.0, 150.0, 130.0];
pub const EXTRA: usize = 22;
pub const ORDERED: usize = 31;
const FIRST_EXTRA: u8 = Column::Folders as u8;
pub const EXTRA_WIDTHS: [f32; EXTRA] = [90.0, 150.0, 110.0, 110.0, 110.0, 90.0, 110.0, 90.0, 90.0, 110.0, 100.0, 160.0, 110.0, 140.0, 140.0, 160.0, 160.0, 140.0, 140.0, 96.0, 200.0, 150.0];
const DEFAULT_HIDDEN: u8 = 1 << Column::Created as u8;
const DEFAULT_EXTRA: u32 = 1 << (Column::Folders as u8 - FIRST_EXTRA) | 1 << (Column::Free as u8 - FIRST_EXTRA) | 1 << (Column::FileSystem as u8 - FIRST_EXTRA) | 1 << (Column::Percent as u8 - FIRST_EXTRA) | 1 << (Column::Files as u8 - FIRST_EXTRA);
const DEFAULT_WIDTHS: [f32; 7] = [0.0, 150.0, 140.0, 90.0, 220.0, 150.0, 150.0];
pub const DEFAULT_ORDER: [Column; ORDERED] = [
    Column::Name,
    Column::GitStatus,
    Column::Origin,
    Column::Deleted,
    Column::Type,
    Column::Modified,
    Column::Folders,
    Column::Files,
    Column::Size,
    Column::Volume,
    Column::Created,
    Column::Accessed,
    Column::FolderUsage,
    Column::Tag,
    Column::Free,
    Column::Percent,
    Column::FileSystem,
    Column::Attributes,
    Column::ImageSize,
    Column::Duration,
    Column::Artist,
    Column::Version,
    Column::DateTaken,
    Column::CameraModel,
    Column::Album,
    Column::Title,
    Column::Authors,
    Column::Company,
    Column::Rating,
    Column::Comment,
    Column::PortableTags,
];
const ALL_COLUMNS: [Column; ORDERED] = [
    Column::Name,
    Column::Modified,
    Column::Type,
    Column::Size,
    Column::Origin,
    Column::Deleted,
    Column::Created,
    Column::Tag,
    Column::Folders,
    Column::Accessed,
    Column::Volume,
    Column::FolderUsage,
    Column::Free,
    Column::FileSystem,
    Column::Percent,
    Column::Files,
    Column::Attributes,
    Column::ImageSize,
    Column::Duration,
    Column::Artist,
    Column::Version,
    Column::DateTaken,
    Column::CameraModel,
    Column::Album,
    Column::Title,
    Column::Authors,
    Column::Company,
    Column::GitStatus,
    Column::Rating,
    Column::Comment,
    Column::PortableTags,
];

fn git_widths() -> [f32; 5] {
    GIT_WIDTHS
}

fn extra_shown() -> u32 {
    DEFAULT_EXTRA
}

fn extra_widths() -> [f32; EXTRA] {
    EXTRA_WIDTHS
}

fn column_order() -> [u8; ORDERED] {
    DEFAULT_ORDER.map(|c| c as u8)
}

impl Default for Columns {
    fn default() -> Self {
        Self { hidden: DEFAULT_HIDDEN, widths: DEFAULT_WIDTHS, git: 0, git_widths: GIT_WIDTHS, extra: DEFAULT_EXTRA, extra_widths: EXTRA_WIDTHS, order: column_order() }
    }
}

fn min_width(c: Column) -> f32 {
    if c == Column::Name {
        super::NAME_MIN_W
    } else {
        MIN_COL_W
    }
}

fn max_width(c: Column) -> f32 {
    if c == Column::Name {
        MAX_NAME_W
    } else {
        MAX_COL_W
    }
}

fn git_slot(c: Column) -> usize {
    c as usize - Column::GitStatus as usize
}

fn extra_slot(c: Column) -> Option<usize> {
    (c as u8 >= FIRST_EXTRA && !c.is_git()).then(|| {
        let slot = (c as u8 - FIRST_EXTRA) as usize;
        if c as u8 > Column::GitHash as u8 {
            slot - super::GIT_COLUMNS.len()
        } else {
            slot
        }
    })
}

impl Columns {
    pub fn shown(&self, c: Column) -> bool {
        if c.is_git() {
            return (self.git >> git_slot(c)) & 1 == 1;
        }
        if let Some(k) = extra_slot(c) {
            return (self.extra >> k) & 1 == 1;
        }
        c == Column::Name || ((self.hidden >> c as u8) & 1 == 1) == (c == Column::Tag)
    }

    pub fn width(&self, c: Column) -> f32 {
        if c.is_git() {
            let w = self.git_widths[git_slot(c)];
            return if (MIN_COL_W..=MAX_COL_W).contains(&w) { w } else { GIT_WIDTHS[git_slot(c)] };
        }
        if let Some(k) = extra_slot(c) {
            return self.extra_widths[k];
        }
        self.widths[c.slot()]
    }

    pub fn set_width(&mut self, c: Column, w: f32) {
        match (c.is_git(), extra_slot(c)) {
            (true, _) => self.git_widths[git_slot(c)] = w,
            (false, Some(k)) => self.extra_widths[k] = w,
            (false, None) => self.widths[c.slot()] = w,
        }
    }

    pub fn toggle(&mut self, c: Column) {
        match (c, extra_slot(c)) {
            (Column::Name, _) => {}
            (c, _) if c.is_git() => self.git ^= 1 << git_slot(c),
            (_, Some(k)) => self.extra ^= 1 << k,
            (c, None) => self.hidden ^= 1 << c as u8,
        }
    }

    pub fn ordered(&self, kinds: &[Column]) -> Vec<Column> {
        let mut out: Vec<Column> = self.order.iter().filter_map(|&id| ALL_COLUMNS.iter().copied().find(|&c| c as u8 == id)).filter(|c| kinds.contains(c)).collect();
        let missing: Vec<Column> = kinds.iter().copied().filter(|c| !out.contains(c)).collect();
        out.extend(missing);
        if let Some(k) = out.iter().position(|&c| c == Column::Name) {
            out[..=k].rotate_right(1);
        }
        out
    }

    pub fn shift(&mut self, c: Column, kinds: &[Column], right: bool) {
        let shown: Vec<Column> = self.ordered(kinds).into_iter().filter(|&x| self.shown(x)).collect();
        let Some(k) = shown.iter().position(|&x| x == c) else { return };
        let other = match right {
            true => shown.get(k + 1),
            false => k.checked_sub(1).and_then(|j| shown.get(j)),
        };
        let Some(&other) = other.filter(|&&o| o != Column::Name && c != Column::Name) else { return };
        let (a, b) = (self.order.iter().position(|&id| id == c as u8), self.order.iter().position(|&id| id == other as u8));
        if let (Some(a), Some(b)) = (a, b) {
            self.order.swap(a, b);
        }
    }

    pub fn place(&mut self, c: Column, kinds: &[Column], slot: usize) {
        let shown: Vec<Column> = self.ordered(kinds).into_iter().filter(|&x| self.shown(x)).collect();
        let Some(from) = shown.iter().position(|&x| x == c).filter(|_| c != Column::Name) else { return };
        let mut seq = shown.clone();
        seq.remove(from);
        let to = if slot > from { slot - 1 } else { slot };
        seq.insert(to.clamp(1, seq.len()), c);
        let ids: Vec<u8> = seq.iter().map(|&x| x as u8).filter(|id| self.order.contains(id)).collect();
        let mut at: Vec<usize> = ids.iter().filter_map(|id| self.order.iter().position(|o| o == id)).collect();
        at.sort_unstable();
        for (k, id) in at.into_iter().zip(ids) {
            self.order[k] = id;
        }
    }

    pub fn is_default(&self) -> bool {
        let d = Self::default();
        self.hidden == d.hidden && self.extra == d.extra && self.order == d.order && self.widths == d.widths && self.extra_widths == d.extra_widths
    }

    pub fn restored(self) -> Self {
        Self { git: self.git, git_widths: self.git_widths, ..Self::default() }
    }

    pub fn sanitized(mut self) -> Self {
        let d = Self::default();
        for (k, (w, dw)) in self.widths.iter_mut().zip(d.widths).chain(self.extra_widths.iter_mut().zip(d.extra_widths)).enumerate() {
            let max = if k == 0 { MAX_NAME_W } else { MAX_COL_W };
            if !(w.is_finite() && (MIN_COL_W..=max).contains(w)) {
                *w = dw;
            }
        }
        self.hidden &= 0xFE;
        let mut seen = self.order;
        seen.sort_unstable();
        if seen != ALL_COLUMNS.map(|c| c as u8) {
            self.order = d.order;
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FolderView {
    pub layout: LayoutMode,
    pub sort: SortSpec,
    pub group: GroupSpec,
    pub columns: Columns,
    #[serde(skip)]
    pub sizes: Sizes,
    #[serde(skip)]
    pub zoom: u8,
    #[serde(skip)]
    pub subfolders: bool,
}

impl FolderView {
    pub fn sanitized(mut self) -> Self {
        self.columns = self.columns.sanitized();
        self.sizes = self.sizes.sanitized();
        self.zoom = super::layouts::zoom_of(self.layout, self.zoom);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewPrefs {
    #[serde(skip)]
    pub git_integration: bool,
    pub same_for_all: bool,
    pub defaults: FolderView,
    pub auto_fit: bool,
    pub show_dotfiles: bool,
    pub show_system: bool,
    pub show_extensions: bool,
    pub auto_sizes: bool,
    #[serde(skip)]
    pub count_folders: bool,
    #[serde(skip)]
    pub count_files: bool,
    pub status_bar: bool,
    pub split_count: bool,
    pub checkboxes: bool,
    pub hover_select: bool,
    #[serde(skip, default = "yes")]
    pub command_descriptions: bool,
    #[serde(skip, default = "yes")]
    pub thumbnails: bool,
    #[serde(skip, default = "thumb_cache_mb")]
    pub thumb_cache_mb: u32,
    #[serde(skip)]
    pub show_streams: bool,
    #[serde(skip)]
    pub retain_filter: bool,
}

fn yes() -> bool {
    true
}

fn thumb_cache_mb() -> u32 {
    THUMB_CACHE_MB.1
}

impl ViewPrefs {
    pub fn sanitized(mut self) -> Self {
        self.defaults = self.defaults.sanitized();
        self.thumb_cache_mb = self.thumb_cache_mb.clamp(THUMB_CACHE_MB.0, THUMB_CACHE_MB.2);
        self
    }
}

impl Default for ViewPrefs {
    fn default() -> Self {
        Self {
            git_integration: false,
            same_for_all: false,
            defaults: FolderView::default(),
            auto_fit: false,
            show_dotfiles: true,
            show_system: false,
            show_extensions: true,
            auto_sizes: false,
            count_folders: false,
            count_files: false,
            status_bar: true,
            split_count: false,
            checkboxes: true,
            hover_select: false,
            command_descriptions: true,
            thumbnails: true,
            thumb_cache_mb: THUMB_CACHE_MB.1,
            show_streams: false,
            retain_filter: false,
        }
    }
}

#[derive(Default)]
struct Lru {
    map: FxHashMap<u64, (u64, FolderView)>,
    deep: Vec<u64>,
    clock: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    None,
    Folder,
    Subfolders,
}

pub(super) fn view_mode_glyph(mode: ViewMode) -> &'static str {
    match mode {
        ViewMode::None => "\u{E8A9}",
        ViewMode::Folder => G_FOLDER,
        ViewMode::Subfolders => "\u{E8F4}",
    }
}

#[derive(Clone, Default)]
pub struct FolderViews(Arc<Mutex<Lru>>);

impl FolderViews {
    fn lock(&self) -> MutexGuard<'_, Lru> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, key: u64) -> Option<FolderView> {
        let mut l = self.lock();
        l.clock += 1;
        let now = l.clock;
        l.map.get_mut(&key).map(|e| {
            e.0 = now;
            e.1
        })
    }

    pub fn put(&self, key: u64, v: FolderView) {
        let mut l = self.lock();
        l.clock += 1;
        let now = l.clock;
        l.map.insert(key, (now, v));
        if l.map.len() > FOLDER_VIEWS_CAP {
            let mut stamps: Vec<u64> = l.map.values().map(|e| e.0).collect();
            let cut = stamps.len() - FOLDER_VIEWS_CAP * 3 / 4;
            let keep = *stamps.select_nth_unstable(cut).1;
            l.map.retain(|_, e| e.0 >= keep);
            let Lru { map, deep, .. } = &mut *l;
            deep.retain(|k| map.contains_key(k));
        }
    }

    pub fn mode(&self, key: u64) -> ViewMode {
        let l = self.lock();
        match (l.map.contains_key(&key), l.deep.contains(&key)) {
            (false, _) => ViewMode::None,
            (true, false) => ViewMode::Folder,
            (true, true) => ViewMode::Subfolders,
        }
    }

    pub fn set_mode(&self, key: u64, mode: ViewMode, v: FolderView) {
        if mode == ViewMode::None {
            let mut l = self.lock();
            l.map.remove(&key);
            l.deep.retain(|&k| k != key);
            return;
        }
        if !self.lock().map.contains_key(&key) {
            self.put(key, v);
        }
        let mut l = self.lock();
        l.deep.retain(|&k| k != key);
        if mode == ViewMode::Subfolders {
            l.deep.push(key);
        }
    }

    pub fn owner(&self, keys: &[u64]) -> Option<u64> {
        let l = self.lock();
        let (first, rest) = keys.split_first()?;
        if l.map.contains_key(first) {
            return Some(*first);
        }
        rest.iter().copied().find(|k| l.deep.contains(k) && l.map.contains_key(k))
    }

    pub fn deep_keys(&self) -> Vec<u64> {
        self.lock().deep.clone()
    }

    pub fn set_deep(&self, keys: Vec<u64>) {
        let mut l = self.lock();
        let Lru { map, deep, .. } = &mut *l;
        *deep = keys.into_iter().filter(|k| map.contains_key(k)).collect();
    }

    pub fn clear(&self) {
        let mut l = self.lock();
        l.map.clear();
        l.deep.clear();
    }

    pub fn len(&self) -> usize {
        self.lock().map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn entries(&self) -> Vec<(u64, FolderView)> {
        let l = self.lock();
        let mut v: Vec<(u64, u64, FolderView)> = l.map.iter().map(|(&k, &(at, f))| (at, k, f)).collect();
        v.sort_unstable_by_key(|e| e.0);
        v.into_iter().map(|(_, k, f)| (k, f)).collect()
    }

    pub fn from_entries(entries: Vec<(u64, FolderView)>) -> Self {
        let mut l = Lru::default();
        let skip = entries.len().saturating_sub(FOLDER_VIEWS_CAP);
        for (k, f) in entries.into_iter().skip(skip) {
            l.clock += 1;
            l.map.insert(k, (l.clock, f.sanitized()));
        }
        Self(Arc::new(Mutex::new(l)))
    }
}

impl PartialEq for FolderViews {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0) || self.entries() == o.entries()
    }
}

impl std::fmt::Debug for FolderViews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FolderViews({})", self.len())
    }
}

fn lineage(loc: &Location) -> Vec<u64> {
    std::iter::successors(Some(loc.clone()), Location::parent).map(|l| folder_key(&l)).collect()
}

pub fn folder_key(loc: &Location) -> u64 {
    let mut h = FxHasher::default();
    match loc {
        Location::Local(p) if !p.case_sensitive() => p.as_bytes().iter().for_each(|b| h.write_u8(b.to_ascii_lowercase())),
        _ => loc.to_bytes().iter().for_each(|&b| h.write_u8(b)),
    }
    h.finish()
}

struct Pick {
    tab: TabId,
    idx: u32,
    at: Option<Instant>,
}

struct Autoscroll {
    anchor: f32,
    y: f32,
    moved: bool,
}

#[derive(Default)]
pub(super) struct Checks {
    pub hover: Option<usize>,
    pub spare: Vec<(u32, bool)>,
    seen: Vec<(u32, bool)>,
    fresh: Vec<(u32, Instant)>,
}

impl Checks {
    pub fn progress(&self, i: u32, now: Instant) -> f32 {
        let initial = if self.seen.binary_search_by_key(&i, |s| s.0).is_ok_and(|k| !self.seen[k].1) { 0.0 } else { 1.0 };
        self.fresh.iter().find(|f| f.0 == i).map_or(initial, |f| (now.saturating_duration_since(f.1).as_secs_f32() / CHECK_IN.as_secs_f32()).min(1.0))
    }

    pub fn settle(&mut self, mut drawn: Vec<(u32, bool)>, animate: bool, now: Instant) -> bool {
        drawn.sort_unstable();
        if animate {
            for &(i, shown) in &drawn {
                let was_hidden = self.seen.binary_search_by_key(&i, |s| s.0).is_ok_and(|k| !self.seen[k].1);
                if shown && was_hidden && !self.fresh.iter().any(|f| f.0 == i) {
                    self.fresh.push((i, now));
                }
            }
        }
        self.fresh.retain(|f| animate && now.saturating_duration_since(f.1) < CHECK_IN && drawn.binary_search(&(f.0, true)).is_ok());
        self.spare = std::mem::replace(&mut self.seen, drawn);
        self.spare.clear();
        !self.fresh.is_empty()
    }
}

pub(super) fn shows_check(enabled: bool, selected: bool, icon_hovered: bool) -> bool {
    enabled && (selected || icon_hovered)
}

#[derive(Default)]
pub(super) struct Details {
    pub checks: Checks,
    pick: Option<Pick>,
    autoscroll: Option<Autoscroll>,
    swallow: Option<MouseButton>,
    pub middle_at: Option<(f32, f32)>,
    pub middle_on_empty: bool,
    pub elided: Vec<usize>,
    pub pane_elided: Vec<(usize, usize)>,
    head_press: Option<(Column, f32, f32)>,
}

impl Column {
    pub(super) fn slot(self) -> usize {
        if self == Column::Tag {
            Column::Deleted as usize
        } else {
            self as usize
        }
    }
}

impl Tab {
    pub(super) fn folder_view(&self) -> FolderView {
        let (mut sort, mut group) = (self.view_spec.sort, self.view_spec.group);
        if self.suspended_tag_sort {
            sort.field = SortField::Tag;
        }
        if self.suspended_tag_group {
            group.field = GroupField::Tag;
        }
        FolderView { layout: self.mode, sort, group, columns: self.columns, sizes: self.sizes, zoom: self.zoom, subfolders: self.subfolders }
    }

    pub(super) fn set_folder_view(&mut self, f: FolderView) {
        self.mode = f.layout;
        self.sizes = f.sizes;
        self.zoom = super::layouts::zoom_of(f.layout, f.zoom);
        self.subfolders = f.subfolders;
        self.suspended_tag_sort = false;
        self.suspended_tag_group = false;
        self.view_spec.sort = f.sort;
        self.view_spec.group = f.group;
        self.columns = f.columns;
    }
}

const DATE_GROUPS: [S; 6] = [S::DetailsGroupToday, S::DetailsGroupYesterday, S::DetailsGroupLastWeek, S::DetailsGroupLastMonth, S::DetailsGroupLastYear, S::DetailsGroupLongAgo];
const NAME_GROUPS: [S; 4] = [S::DetailsGroupNameAh, S::DetailsGroupNameIp, S::DetailsGroupNameQz, S::DetailsGroupOther];
const ITEM_GROUPS: [S; 5] = [S::DetailsGroupThousands, S::DetailsGroupHundreds, S::DetailsGroupDozens, S::DetailsGroupFew, S::DetailsGroupNoItems];
const DIMENSION_GROUPS: [S; 4] = [S::DetailsDimensionsGroupVeryLarge, S::DetailsDimensionsGroupLarge, S::DetailsDimensionsGroupMedium, S::DetailsDimensionsGroupSmall];
const LENGTH_GROUPS: [S; 3] = [S::DetailsLengthGroupLong, S::DetailsLengthGroupMedium, S::DetailsLengthGroupShort];

fn bucket_label(s: &mut impl std::fmt::Write, table: &[S], bucket: u64) {
    let _ = s.write_str(table.get(bucket as usize).map_or(S::DetailsGroupUnspecified, |&k| k).t());
}

const NO_ITEMS: &str = "--";
const G_CALENDAR: &str = "\u{E787}";
const WINDOWS_COLUMNS: [Column; 25] = [
    Column::Name,
    Column::Type,
    Column::Modified,
    Column::Folders,
    Column::Files,
    Column::Size,
    Column::Volume,
    Column::Created,
    Column::Accessed,
    Column::FolderUsage,
    Column::Tag,
    Column::Attributes,
    Column::ImageSize,
    Column::Duration,
    Column::Artist,
    Column::Version,
    Column::DateTaken,
    Column::CameraModel,
    Column::Album,
    Column::Title,
    Column::Authors,
    Column::Company,
    Column::Rating,
    Column::Comment,
    Column::PortableTags,
];
const WINDOWS_REPO_COLUMNS: [Column; 30] = [
    Column::Name,
    Column::Type,
    Column::Modified,
    Column::Folders,
    Column::Files,
    Column::Size,
    Column::Volume,
    Column::Created,
    Column::Accessed,
    Column::FolderUsage,
    Column::Tag,
    Column::Attributes,
    Column::ImageSize,
    Column::Duration,
    Column::Artist,
    Column::Version,
    Column::DateTaken,
    Column::CameraModel,
    Column::Album,
    Column::Title,
    Column::Authors,
    Column::Company,
    Column::GitStatus,
    Column::GitMessage,
    Column::GitAuthor,
    Column::GitDate,
    Column::GitHash,
    Column::Rating,
    Column::Comment,
    Column::PortableTags,
];

const fn without_tags<const N: usize>(all: &[Column]) -> [Column; N] {
    let mut columns = [Column::Name; N];
    let (mut i, mut k) = (0, 0);
    while i < all.len() {
        if !matches!(all[i], Column::Tag | Column::PortableTags) {
            columns[k] = all[i];
            k += 1;
        }
        i += 1;
    }
    columns
}

pub(super) fn attribute_letters(s: &mut impl std::fmt::Write, attrs: u32) {
    for (bit, letter) in sort::ATTRIBUTE_LETTERS {
        if attrs & bit != 0 {
            let _ = s.write_char(letter);
        }
    }
}

fn percent_text(s: &mut impl std::fmt::Write, part: Option<u64>, whole: u64) {
    if let (Some(part), true) = (part, whole > 0) {
        let p = (part as u128 * 1000 / whole as u128).min(1000) as u64;
        let _ = write!(s, "{}.{}%", p / 10, p % 10);
    }
}

fn percent_label(s: &mut impl std::fmt::Write, bucket: u64) {
    match bucket {
        sort::UNSPECIFIED => {
            let _ = s.write_str(S::DetailsGroupUnspecified.t());
        }
        b => {
            let lo = (9 - b.min(9)) * 10;
            let _ = write!(s, "{lo}% - {}%", lo + 9);
        }
    }
}

impl App {
    pub(super) fn column_kinds(&self) -> &'static [Column] {
        let t = self.tab();
        if t.view_loc.is_recycle_bin() {
            return &BIN_COLUMNS;
        }
        if t.view_loc.path().kind() == PathKind::Computer {
            return &COMPUTER_COLUMNS;
        }
        let repo = t.git.as_ref().is_some_and(|g| g.root.is_some());
        let tags = self.tags_enabled();
        let columns: &[Column] = match (self.caps.unix_paths, repo, tags) {
            (true, true, true) => &REPO_COLUMNS,
            (true, false, true) => &COLUMNS,
            (false, true, true) => &WINDOWS_REPO_COLUMNS,
            (false, false, true) => &WINDOWS_COLUMNS,
            (true, true, false) => &const { without_tags::<{ REPO_COLUMNS.len() - 2 }>(&REPO_COLUMNS) },
            (true, false, false) => &const { without_tags::<{ COLUMNS.len() - 2 }>(&COLUMNS) },
            (false, true, false) => &const { without_tags::<{ WINDOWS_REPO_COLUMNS.len() - 2 }>(&WINDOWS_REPO_COLUMNS) },
            (false, false, false) => &const { without_tags::<{ WINDOWS_COLUMNS.len() - 2 }>(&WINDOWS_COLUMNS) },
        };
        if self.metadata_enabled() {
            columns
        } else {
            &columns[..columns.len() - super::PORTABLE_COLUMNS.len() + usize::from(!tags)]
        }
    }

    pub fn columns(&self) -> Vec<Column> {
        let cols = self.tab().columns;
        cols.ordered(self.column_kinds()).into_iter().filter(|&c| cols.shown(c)).collect()
    }

    pub fn folder_views(&self) -> &FolderViews {
        &self.settings.folders
    }

    fn view_for(&self, t: &Tab) -> FolderView {
        let inherited = if t.mode == LayoutMode::Columns { t.folder_view() } else { self.prefs.defaults };
        self.settings.folders.owner(&lineage(t.location())).and_then(|k| self.settings.folders.get(k)).unwrap_or(inherited)
    }

    pub(super) fn has_saved_view(&self, location: &Location) -> bool {
        self.settings.folders.owner(&lineage(location)).is_some()
    }

    pub(super) fn view_mode(&self) -> ViewMode {
        self.settings.folders.mode(folder_key(self.current_location()))
    }

    pub(super) fn set_view_mode(&mut self, mode: ViewMode) {
        let t = self.tab();
        self.settings.folders.set_mode(folder_key(t.location()), mode, t.folder_view());
        self.dirty = true;
    }

    pub(super) fn cycle_view_mode(&mut self) {
        self.set_view_mode(match self.view_mode() {
            ViewMode::None => ViewMode::Folder,
            ViewMode::Folder => ViewMode::Subfolders,
            ViewMode::Subfolders => ViewMode::None,
        });
    }

    pub(super) fn view_mode_menu(&mut self) {
        let mode = self.view_mode();
        let r = self.layout.view;
        let menu = self.collect(|_, m| {
            m.header(S::DetailsViewSaved.t());
            for (v, label) in [(ViewMode::None, S::DetailsViewNone), (ViewMode::Folder, S::DetailsViewFolder), (ViewMode::Subfolders, S::DetailsViewSubfolders)] {
                m.radio_place(label.t(), PlaceCmd::ViewMode(v), view_mode_glyph(v), v == mode);
            }
            m.separator();
            m.place_icon(S::DetailsViewDefault.t(), PlaceCmd::DefaultView, "", mode == ViewMode::Folder);
        });
        self.button_menu(Hit::ViewMode, r.x, r.bottom(), menu);
    }

    pub(super) fn clear_folder_views(&mut self) {
        self.settings.folders.clear();
        self.dirty = true;
    }

    pub(super) fn load_tab(&mut self, k: usize, select: Option<Vec<u8>>, now: Instant) {
        self.load_tab_restored(k, select, None, now);
    }

    pub(super) fn load_tab_restored(&mut self, k: usize, select: Option<Vec<u8>>, restore: Option<crate::nav::Restore>, now: Instant) {
        let gen = self.gen();
        let arriving = self.tabs.items[k].view_loc != *self.tabs.items[k].location();
        let fresh = arriving || self.tabs.items[k].view.is_none();
        if arriving {
            let loc = self.tabs.items[k].location().clone();
            self.count_visit(&loc);
        }
        if !self.prefs.same_for_all {
            let fv = self.view_for(&self.tabs.items[k]);
            self.tabs.items[k].set_folder_view(fv);
        }
        if fresh && self.tabs.items[k].location().is_root() {
            self.tabs.items[k].subfolders = false;
        }
        self.sync_spec(k);
        self.tabs.items[k].retain_filter = self.prefs.retain_filter;
        let case = self.case;
        self.tabs.items[k].load(gen, select, restore, case, now, &mut self.effects);
        if !self.nav.sidebar.prefs.saved_servers.is_empty() {
            self.show_saved_servers(k);
        }
        self.git_refresh(k, false);
        self.place_loaded(k);
    }

    pub(super) fn sync_spec(&mut self, k: usize) {
        let (p, tz) = (&self.prefs, self.utc_offset_min);
        let tags_enabled = self.tags_enabled();
        let t = &mut self.tabs.items[k];
        let (deep, tree) = (t.subfolders, t.mode == LayoutMode::Tree);
        let hide_companions = self.settings.hide_companions && t.location().provider() == crate::location::ProviderId::Local;
        let v = &mut t.view_spec;
        if t.suspended_tag_sort || v.sort.field == SortField::Tag {
            t.suspended_tag_sort = !tags_enabled;
            v.sort.field = if tags_enabled { SortField::Tag } else { SortField::Name };
        }
        if t.suspended_tag_group || v.group.field == GroupField::Tag {
            t.suspended_tag_group = !tags_enabled;
            v.group.field = if tags_enabled { GroupField::Tag } else { GroupField::None };
        }
        v.hide_dotfiles = !p.show_dotfiles;
        v.hide_companions = hide_companions;
        v.show_system = p.show_system;
        v.show_streams = p.show_streams;
        v.deep = deep;
        v.tree = tree;
        let dated = v.group.field.is_date();
        v.utc_offset_min = if dated { tz } else { 0 };
        v.today = if dated { format::local_days(format::now_ticks(), tz) } else { 0 };
    }

    pub(super) fn remember_view(&mut self) {
        if self.prefs.same_for_all {
            return;
        }
        let t = self.tab();
        let special = matches!(t.location().path().kind(), PathKind::RecycleBin | PathKind::Computer | PathKind::Home);
        match self.settings.folders.owner(&lineage(t.location())) {
            Some(k) => self.settings.folders.put(k, t.folder_view()),
            None if special => self.settings.folders.put(folder_key(t.location()), t.folder_view()),
            None if t.mode != LayoutMode::Columns => self.prefs.defaults = t.folder_view(),
            None => {}
        }
    }

    pub(super) fn change_view(&mut self, f: impl FnOnce(&mut Tab)) {
        let k = self.tabs.cur;
        let before = self.tabs.items[k].view_spec;
        f(&mut self.tabs.items[k]);
        self.sync_spec(k);
        if self.tabs.items[k].view_spec != before {
            self.resort(k);
        }
        self.remember_view();
        self.layout();
        if !self.folder_stats_visible() {
            self.tab_mut().stop_sizes();
        }
        self.dirty = true;
    }

    pub(super) fn sort_by(&mut self, field: SortField) {
        if self.tab().view_spec.sort.field != field || self.tab().suspended_tag_sort {
            self.tab_mut().suspended_tag_sort = false;
            self.change_view(|t| t.view_spec.sort = SortSpec { field, descending: false, ..t.view_spec.sort });
        }
    }

    pub(super) fn sort_column(&mut self, field: SortField) {
        self.tab_mut().suspended_tag_sort = false;
        self.change_view(|t| {
            let s = &mut t.view_spec.sort;
            s.descending = s.field == field && !s.descending;
            s.field = field;
        });
    }

    pub(super) fn set_descending(&mut self, descending: Option<bool>) {
        self.change_view(|t| {
            let s = &mut t.view_spec.sort;
            s.descending = descending.unwrap_or(!s.descending);
        });
    }

    pub(super) fn set_folders(&mut self, folders: Folders) {
        self.change_view(|t| t.view_spec.sort.folders = folders);
    }

    pub(super) fn group_by(&mut self, field: GroupField) {
        self.tab_mut().suspended_tag_group = false;
        self.change_view(|t| t.view_spec.group.field = field);
    }

    pub(super) fn toggle_column(&mut self, c: Column) {
        if c != Column::Name {
            self.change_view(|t| t.columns.toggle(c));
            if c.is_git() {
                self.git_refresh(self.tabs.cur, false);
            }
            if self.prefs.auto_fit {
                self.request_auto_fit(self.tabs.cur);
            }
            if matches!(c, Column::Size | Column::Folders | Column::Files) {
                self.compute_dir_sizes();
            }
        }
    }

    pub(super) fn press_column_edge(&mut self, i: usize, x: f32) {
        let Some(&col) = self.layout.columns.get(i) else { return };
        let scale = self.content_px();
        let base = self.tab().columns;
        let rendered: Vec<(Column, f32)> = self.layout.columns.iter().zip(&self.layout.cols).filter(|(&c, _)| base.shown(c)).map(|(&c, r)| (c, r.w / scale)).collect();
        let mut start = base;
        for (c, w) in rendered {
            start.set_width(c, w);
        }
        self.drag = super::Drag::ColSep { col, start_x: x, start, moved: false };
    }

    pub(super) fn drag_column_edge(&mut self, x: f32) {
        let super::Drag::ColSep { col, start_x, start, moved } = self.drag else { return };
        if !moved && (x - start_x).abs() < 1.0 {
            return;
        }
        self.drag = super::Drag::ColSep { col, start_x, start, moved: true };
        let dx = (x - start_x) / self.content_px();
        let from = start.width(col);
        let mut cols = start;
        cols.set_width(col, (from + dx).round().clamp(min_width(col).min(from), max_width(col).max(from)));
        self.change_view(|t| t.columns = cols);
    }

    pub(super) fn table_scroll(&mut self, total: f32, bar: f32) -> f32 {
        let l = &mut self.layout;
        let over = (total - l.list.w).floor();
        if over < 1.0 || l.list.h <= 2.0 * bar {
            (l.htrack, l.hthumb, l.hmax) = (Rect::default(), Rect::default(), 0.0);
            self.tab_mut().scroll_x = 0.0;
            return 0.0;
        }
        l.list.h -= bar;
        l.htrack = Rect::new(l.list.x, l.list.bottom(), l.list.w, bar);
        l.hmax = over;
        let sx = self.tab().scroll_x.clamp(0.0, over).round();
        self.tab_mut().scroll_x = sx;
        let l = &mut self.layout;
        let (tr, inset) = (l.htrack, (bar / 4.0).round());
        let tw = (tr.w * l.list.w / total).max(2.0 * bar).min(tr.w);
        l.hthumb = Rect::new((tr.x + (tr.w - tw) * sx / over).round(), tr.y + inset, tw, tr.h - 2.0 * inset);
        sx
    }

    pub(super) fn scroll_table_to(&mut self, x: f32) {
        let max = self.layout.hmax;
        let t = self.tab_mut();
        let to = x.clamp(0.0, max).round();
        if to != t.scroll_x {
            t.scroll_x = to;
            self.layout();
            self.dirty = true;
        }
    }

    pub(super) fn table_wheel(&mut self, dx: f32, dy: f32) -> bool {
        let side = super::pointer::sideways(dx, dy, self.mods.shift);
        if side == 0.0 || !self.layout.mode.table() || self.layout.hmax <= 0.0 {
            return false;
        }
        self.scroll_table_to(self.tab().scroll_x + side * self.wheel_step());
        dx == 0.0
    }

    pub(super) fn hbar_down(&mut self, h: Hit, x: f32) {
        let th = self.layout.hthumb;
        match h {
            Hit::HThumb => self.drag = Drag::HThumb { grab: x - th.x },
            Hit::HTrack => self.scroll_table_to(self.tab().scroll_x + if x < th.x { -self.layout.list.w } else { self.layout.list.w }),
            _ => {}
        }
    }

    pub(super) fn drag_hthumb(&mut self, x: f32, grab: f32) {
        let (tr, th, max) = (self.layout.htrack, self.layout.hthumb, self.layout.hmax);
        self.scroll_table_to((x - grab - tr.x) / (tr.w - th.w).max(1.0) * max);
    }

    pub(super) fn header_clip(&self, r: Rect) -> Rect {
        let l = self.layout.list;
        let (x0, x1) = (r.x.max(l.x), r.right().min(l.right()));
        Rect { x: x0, w: (x1 - x0).max(0.0), ..r }
    }

    pub(super) fn draw_hbar<B: TextBackend>(&self, g: &mut Gfx<B>, th: &Theme) {
        let r = self.layout.hthumb;
        if r.w > 0.0 {
            let hot = matches!(self.hover, Hit::HThumb | Hit::HTrack) || matches!(self.drag, Drag::HThumb { .. });
            g.dl.round_rect(r, if hot { th.scrollbar_hover } else { th.scrollbar }, r.h / 2.0);
        }
    }

    pub(super) fn press_header(&mut self, i: usize, x: f32) {
        self.details.head_press = self.layout.columns.get(i).filter(|&&c| c != Column::Name).map(|&c| (c, x, x - self.layout.cols[i].x));
    }

    pub(super) fn move_header(&mut self, x: f32) -> bool {
        if let Drag::ColMove { col, grab, .. } = self.drag {
            self.drag = Drag::ColMove { col, x, grab };
            self.dirty = true;
            return true;
        }
        let Some((col, x0, grab)) = self.details.head_press else { return false };
        if self.drag != Drag::None || (x - x0).abs() < self.s(6.0) {
            return false;
        }
        self.details.head_press = None;
        self.drag = Drag::ColMove { col, x, grab };
        self.tip_hide();
        self.dirty = true;
        true
    }

    pub(super) fn release_header(&mut self) {
        self.details.head_press = None;
    }

    fn shown_cols(&self) -> Vec<Rect> {
        let cols = self.tab().columns;
        self.layout.columns.iter().zip(&self.layout.cols).filter(|(&c, _)| cols.shown(c)).map(|(_, &r)| r).collect()
    }

    pub(super) fn column_slot(&self, x: f32) -> (usize, f32) {
        let shown = self.shown_cols();
        let slot = shown.iter().take_while(|r| r.x + r.w / 2.0 < x).count().max(1);
        let edge = shown.get(slot).map_or_else(|| shown.last().map_or(x, |r| r.right()), |r| r.x);
        (slot, edge)
    }

    pub(super) fn drop_column(&mut self, col: Column, x: f32) {
        let (slot, _) = self.column_slot(x);
        let kinds = self.column_kinds();
        self.change_view(|t| t.columns.place(col, kinds, slot));
    }

    pub(super) fn draw_column_move<B: TextBackend>(&self, g: &mut Gfx<B>, th: &Theme) {
        let Drag::ColMove { col, x, grab } = self.drag else { return };
        let Some(k) = self.layout.columns.iter().position(|&c| c == col) else { return };
        let (h, r) = (self.layout.header, self.layout.cols[k]);
        let (_, edge) = self.column_slot(x);
        g.dl.rect(self.header_clip(r), th.button_hover);
        let ghost = Rect::new((x - grab).round(), h.y, r.w, h.h);
        g.dl.set_clip(Some(self.header_clip(ghost)));
        g.dl.rect(ghost, th.selection.alpha(0x60));
        let font = self.content_font(12.0);
        let m = g.metrics(font);
        g.text(ghost.x + self.cs(10.0), (h.y + (h.h + m.ascent - m.descent) / 2.0).round(), col.title(), font, th.text, (ghost.w - self.cs(20.0)).max(0.0));
        g.dl.set_clip(None);
        let bar = self.cs(2.0).max(2.0);
        g.dl.rect(Rect::new((edge - bar / 2.0).round(), h.y, bar, h.h), th.accent);
    }

    pub(super) fn request_fit(&mut self) {
        let t = self.tab_mut();
        (t.fit_pending, t.fit_keeps_name) = (true, false);
        self.dirty = true;
    }

    fn request_auto_fit(&mut self, k: usize) {
        let t = &mut self.tabs.items[k];
        if !t.fit_pending {
            (t.fit_pending, t.fit_keeps_name) = (true, true);
        }
        self.dirty = true;
    }

    pub(super) fn toggle_auto_fit(&mut self) {
        self.prefs.auto_fit = !self.prefs.auto_fit;
        if self.prefs.auto_fit {
            self.request_auto_fit(self.tabs.cur);
        }
    }

    pub(super) fn toggle_pref(&mut self, f: fn(&mut ViewPrefs) -> &mut bool) {
        let stats = (self.prefs.auto_sizes, self.prefs.count_folders, self.prefs.count_files);
        let p = f(&mut self.prefs);
        *p = !*p;
        self.each_pane(|a, k| {
            if !a.folder_stats_visible_in(k) {
                a.tabs.items[k].stop_sizes();
            }
            let before = a.tabs.items[k].view_spec;
            a.sync_spec(k);
            if a.tabs.items[k].view_spec != before {
                a.resort(k);
            }
        });
        if (self.prefs.auto_sizes, self.prefs.count_folders, self.prefs.count_files) != stats {
            self.compute_dir_sizes();
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn set_pref(&mut self, f: fn(&mut ViewPrefs) -> &mut bool, on: bool) {
        if *f(&mut self.prefs) != on {
            self.toggle_pref(f);
        }
    }

    pub(super) fn toggle_streams(&mut self, now: Instant) {
        self.toggle_pref(|p| &mut p.show_streams);
        if self.prefs.show_streams {
            for k in 0..self.tabs.items.len() {
                self.reload(k, now);
            }
        }
    }

    pub(super) fn set_default_view(&mut self) {
        self.prefs.defaults = self.tab().folder_view();
        self.status(S::DetailsStatusDefaultView.t());
    }

    pub(super) fn fit_columns<B: TextBackend>(&mut self, g: &mut Gfx<B>, arena: &Bump) {
        let k = self.tabs.cur;
        if !std::mem::take(&mut self.tabs.items[k].fit_pending) {
            return;
        }
        let only = self.tabs.items[k].fit_column.take();
        let keep_name = std::mem::take(&mut self.tabs.items[k].fit_keeps_name);
        let (font, hfont) = (self.content_font(13.0), self.content_font(12.0));
        let (pad, glyph) = (self.cs(10.0), self.cs(20.0));
        let f = self.flow();
        let lines = self.visible_lines(&f);
        let t = &self.tabs.items[k];
        let Some(v) = &t.view else { return };
        let mut cols = t.columns;
        let name_fixed = cols.width(Column::Name) > 0.0 && !keep_name;

        for &c in self.layout.columns.iter().filter(|&&c| only.map_or(c != Column::Name || name_fixed, |o| o == c)) {
            if c == Column::Name {
                cols.set_width(c, (self.name_fit(g, &f, lines.clone()) / self.content_px()).ceil().clamp(super::NAME_MIN_W, MAX_NAME_W));
                continue;
            }
            let mut w = g.measure(c.title(), hfont) + glyph;
            for line in lines.clone() {
                if let Some(Line::Row(r)) = v.line(line) {
                    w = w.max(g.measure(self.cell_text(arena, v.listing(), v.rows()[r], c), font));
                }
            }
            cols.set_width(c, ((w + 2.0 * pad) / (self.content_px())).clamp(MIN_COL_W, MAX_COL_W).ceil());
        }
        self.change_view(|t| t.columns = cols);
    }

    fn name_fit<B: TextBackend>(&self, g: &mut Gfx<B>, f: &Flow, lines: Range<usize>) -> f32 {
        let (font, pad) = (self.content_font(13.0), self.cs(10.0));
        let lead = if self.prefs.checkboxes { self.header_check(Rect::default()).right() + self.cs(6.0) } else { pad };
        let mut w = lead + g.measure(Column::Name.title(), self.content_font(12.0)) + self.cs(20.0) + pad;
        let Some(v) = &self.tab().view else { return w };
        let l = v.listing();
        for line in lines {
            let Some(Line::Row(r)) = v.line(line) else { continue };
            let i = v.rows()[r];
            let c = self.line_rect(f, line);
            let p = self.item_parts(c);
            let mut end = p.name.x - c.x + g.measure(&self.shown_name(l, i), font) + self.name_marks(g, &l.entries[i as usize], font).1;
            let folder = l.folder(i);
            if !folder.is_empty() && self.layout.mode != LayoutMode::Tree {
                end += self.cs(8.0) + g.measure(&format!("{}{}", super::NESTED_MARK, name::display(folder)), font);
            }
            w = w.max(end + pad);
        }
        w
    }

    pub(super) fn header_menu(&mut self, x: f32, y: f32, col: Option<Column>) {
        let menu = self.build_header_menu(col);
        self.flit_menu(x, y, menu);
    }

    pub(super) fn column_command(&mut self, c: ColumnCmd) {
        let kinds = self.column_kinds();
        match c {
            ColumnCmd::Toggle(c) => self.toggle_column(c),
            ColumnCmd::Shift(c, right) => self.change_view(|t| t.columns.shift(c, kinds, right)),
            ColumnCmd::Fit(c) => {
                self.tab_mut().fit_column = Some(c);
                self.request_fit();
            }
            ColumnCmd::Restore => self.change_view(|t| t.columns = t.columns.restored()),
        }
        self.layout();
    }

    pub(super) fn flit_menu(&mut self, x: f32, y: f32, menu: Vec<MenuItem>) {
        self.context_flit_menu(x, y, menu, super::MenuKind::None);
    }

    pub(super) fn context_flit_menu(&mut self, x: f32, y: f32, menu: Vec<MenuItem>, kind: super::MenuKind) {
        self.menu_owner = None;
        self.menu_right = None;
        self.tip_hide();
        let dir = self.tab().view_loc.path().clone();
        self.effects.push(Effect::ShellMenu(ShellMenu { dir, items: Vec::new(), x, y, extended: false, menu, inline: false, shell: false, kind }));
    }

    pub(super) fn shown_name<'a>(&self, l: &'a Listing, i: u32) -> Cow<'a, str> {
        if let Some(label) = l.labeled(i) {
            return Cow::Borrowed(label);
        }
        let n = l.name(i);
        let ext = l.entries[i as usize].ext_len as usize;
        let shown = self.prefs.show_extensions && !self.never_shows_extension(l, i);
        if shown || ext == 0 || ext + 1 >= n.len() {
            return name::display(n);
        }
        name::display(&n[..n.len() - ext - 1])
    }

    fn never_shows_extension(&self, l: &Listing, i: u32) -> bool {
        if self.caps.unix_paths || l.entries[i as usize].is_dir() {
            return false;
        }
        let ext = l.ext(i);
        match self.nav.sidebar.places.never_shown.as_slice() {
            [] => NEVER_SHOWN_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)),
            known => known.iter().any(|e| ext.eq_ignore_ascii_case(e.as_bytes())),
        }
    }

    pub(super) fn type_text<'a>(&self, arena: &'a Bump, l: &Listing, i: u32) -> &'a str {
        self.item_type(arena, l.name(i), l.entries[i as usize].attrs, l.ext(i))
    }

    pub(super) fn item_type<'a>(&self, arena: &'a Bump, name: &[u8], attrs: u32, ext: &[u8]) -> &'a str {
        if attrs & (attr::DIR | attr::NESTED) == 0 && self.tab().props.is_elf(self.tab().gen, name) {
            return S::DetailsTypeElf.t();
        }
        self.type_of(arena, attrs, ext)
    }

    pub(super) fn type_of<'a>(&self, arena: &'a Bump, attrs: u32, ext: &[u8]) -> &'a str {
        if attrs & attr::VOLUME != 0 {
            return S::DetailsTypeDrive.t();
        }
        if attrs & attr::DIR != 0 {
            return S::DetailsTypeFolder.t();
        }
        if attrs & attr::EXEC != 0 && name::executable_suffix(ext) {
            return S::DetailsTypeExecutable.t();
        }
        match self.type_names.get(crate::name::fold_ext(ext).as_slice()) {
            Some(Some(n)) if !n.is_empty() => arena.alloc_str(n),
            _ if ext.is_empty() => S::DetailsTypeFile.t(),
            _ => {
                let mut s = bumpalo::collections::String::new_in(arena);
                crate::tr_into!(&mut s, S::DetailsTypeExtFile, ext = name::display(ext).to_uppercase());
                s.into_bump_str()
            }
        }
    }

    pub(super) fn cell_text<'a>(&self, arena: &'a Bump, l: &Listing, i: u32, col: Column) -> &'a str {
        let e = &l.entries[i as usize];
        let mut s = bumpalo::collections::String::new_in(arena);
        match col {
            Column::Name => s.push_str(&self.shown_name(l, i)),
            Column::Modified | Column::Deleted => format::datetime_in(&mut s, e.modified, self.utc_offset_min, &self.style),
            Column::Created => format::datetime_in(&mut s, e.created, self.utc_offset_min, &self.style),
            Column::Origin => s.push_str(&name::display(recycle::origin(l, i))),
            Column::Tag => self.tag_text(&mut s, e.tags),
            Column::GitStatus | Column::GitMessage | Column::GitAuthor | Column::GitDate | Column::GitHash => self.git_text(&mut s, l.name(i), col),
            Column::ImageSize | Column::Duration | Column::Artist | Column::Version | Column::DateTaken | Column::CameraModel | Column::Album | Column::Title | Column::Authors | Column::Company | Column::Rating | Column::Comment | Column::PortableTags => {
                self.shell_prop_text(&mut s, l.name(i), col)
            }
            Column::Type => return self.type_text(arena, l, i),
            Column::Size => {
                if !e.is_dir() || e.attrs & attr::SIZE_KNOWN != 0 && (self.prefs.auto_sizes || e.attrs & attr::VOLUME != 0) {
                    format::size_in(&mut s, e.size, self.style.decimal);
                }
            }
            Column::Accessed => {
                if e.accessed > 0 {
                    format::datetime_in(&mut s, e.accessed, self.utc_offset_min, &self.style);
                }
            }
            Column::Folders | Column::Files => {
                if !self.stat_enabled(col) {
                    return s.into_bump_str();
                }
                let count = |st: &crate::listing::DirStats| if col == Column::Folders { st.folders } else { st.files };
                match l.stats(i) {
                    Some(st) if e.is_dir() && count(&st) > 0 => {
                        let _ = write!(s, "{}", count(&st));
                    }
                    Some(_) => s.push_str(NO_ITEMS),
                    None if !e.is_dir() => s.push_str(NO_ITEMS),
                    None => {}
                }
            }
            Column::Volume => percent_text(&mut s, sort::known_size(e), l.volume),
            Column::FolderUsage => percent_text(&mut s, sort::known_size(e), l.total),
            Column::Free => {
                if let Some((free, _)) = l.drive(i) {
                    format::size_in(&mut s, free, self.style.decimal);
                }
            }
            Column::Percent => {
                if let Some(p) = sort::used_permille(l, i) {
                    let _ = write!(s, "{}.{}%", p / 10, p % 10);
                }
            }
            Column::FileSystem => s.push_str(&name::display(sort::file_system(l, i))),
            Column::Attributes => attribute_letters(&mut s, e.attrs),
        }
        s.into_bump_str()
    }

    fn group_label<'a>(&self, arena: &'a Bump, v: &DirView, gr: &Group) -> &'a str {
        let (l, spec, i) = (v.listing(), v.snap().view, gr.first);
        if l.saved_servers != 0 {
            return if i < l.saved_servers { S::SidebarDriveSavedServers.t() } else { S::SidebarDriveDiscoveredServers.t() };
        }
        let e = &l.entries[i as usize];
        let mut s = bumpalo::collections::String::new_in(arena);
        let key = sort::group_key(l, i, &spec).0;
        match spec.group.field {
            GroupField::None => {}
            GroupField::Name => bucket_label(&mut s, &NAME_GROUPS, key),
            GroupField::Type => return self.type_of(arena, e.attrs & !attr::EXEC, l.ext(i)),
            GroupField::Size | GroupField::Free => bucket_label(&mut s, &SIZE_GROUPS, key),
            GroupField::Modified | GroupField::Created | GroupField::Accessed => bucket_label(&mut s, &DATE_GROUPS, key),
            GroupField::Items => bucket_label(&mut s, &ITEM_GROUPS, key),
            GroupField::Volume | GroupField::FolderUsage | GroupField::Percent => percent_label(&mut s, key),
            GroupField::FileSystem => match sort::file_system(l, i) {
                [] => s.push_str(S::DetailsGroupUnspecified.t()),
                fs => s.push_str(&name::display(fs)),
            },
            GroupField::Origin => match recycle::origin(l, i) {
                [] => s.push_str(S::DetailsGroupUnknownLocation.t()),
                o => s.push_str(&name::display(o)),
            },
            GroupField::Tag => s.push_str(self.tag_defs().get(sort::first_tag(e.tags) as usize).map_or(S::DetailsGroupNoTags.t(), |t| t.name.as_str())),
            GroupField::Dimensions => bucket_label(&mut s, &DIMENSION_GROUPS, key),
            GroupField::Duration => bucket_label(&mut s, &LENGTH_GROUPS, key),
            GroupField::Artist => s.push_str(sort::artist(l, i).unwrap_or(S::DetailsGroupUnspecified.t())),
            GroupField::Version if key == sort::UNSPECIFIED => s.push_str(S::DetailsGroupUnspecified.t()),
            GroupField::Version => {
                let _ = write!(s, "{key}.x");
            }
        }
        s.into_bump_str()
    }

    pub(super) fn draw_group_line<B: TextBackend>(&self, g: &mut Gfx<B>, arena: &Bump, th: &Theme, v: &DirView, k: usize, r: Rect) {
        let gr = v.groups()[k];
        let (y, rh, right) = (r.y, r.h, r.right());
        if self.hover == Hit::Group(k) && self.drag == Drag::None {
            g.dl.outline(r.inset(self.cs(4.0), 1.0), th.accent, self.cs(4.0), self.cs(1.0).max(1.0));
        }
        let x0 = r.x + self.cs(10.0);
        centered(g, Rect::new(x0, y, self.cs(16.0), rh), if gr.collapsed { G_CHEVRON } else { G_SORT_DOWN }, self.content_icons(8.0), th.text_dim);
        let mut tx = x0 + self.cs(24.0);
        if let Some(color) = self.group_color(v, &gr) {
            centered(g, Rect::new(tx, y, self.cs(16.0), rh), super::tags::G_TAG, self.content_icons(12.0), color);
            tx += self.cs(22.0);
        } else if v.listing().saved_servers == 0 && v.snap().view.group.field.is_date() {
            centered(g, Rect::new(tx, y, self.cs(16.0), rh), G_CALENDAR, self.content_icons(12.0), th.text_dim);
            tx += self.cs(22.0);
        }
        let bold = FontStyle::new(FontFamily::Ui, 14.0 * self.content_px(), true);
        let m = g.metrics(bold);
        let baseline = (y + (rh + m.ascent - m.descent) / 2.0).round();
        let room = right - tx;
        let w = g.text(tx, baseline, self.group_label(arena, v, &gr), bold, th.text, (room - self.cs(80.0)).max(room * 0.6));
        let mut count = bumpalo::collections::String::new_in(arena);
        let _ = write!(count, "({})", gr.count);
        let cx = tx + w + self.cs(8.0);
        let cw = g.text(cx, baseline, &count, self.content_font(12.0), th.text_dim, f32::INFINITY);
        let sx = cx + cw + self.cs(10.0);
        if sx < right - self.cs(12.0) {
            g.dl.rect(Rect::new(sx, (y + rh / 2.0).round(), right - self.cs(12.0) - sx, 1.0), th.separator);
        }
    }

    pub(super) fn on_loaded(&mut self, k: usize) {
        self.archive_loaded(k);
        if self.prefs.auto_fit {
            self.request_auto_fit(k);
        }
        if k == self.tabs.cur {
            self.compute_dir_sizes();
        }
    }

    pub(super) fn toggle_group(&mut self, k: usize) {
        if let Some(v) = &mut self.tab_mut().view {
            v.toggle_group(k);
        }
        self.layout();
        self.dirty = true;
    }

    pub(super) fn listing_refresh_rect(&self) -> Option<Rect> {
        self.tab().listing_error()?;
        if self.discovery_warning().is_some() {
            return None;
        }
        let list = self.layout.list;
        let (w, h) = (self.s(120.0).min(list.w - self.s(16.0)), self.s(30.0));
        let y = (list.y + self.cs(144.0)).min(list.bottom() - h);
        let y = self.grant_rect().or_else(|| self.eject_rect()).map_or(y, |r| y.max(r.bottom() + self.s(8.0)));
        (w > 0.0 && y >= list.y && y + h <= list.bottom()).then(|| Rect::new((list.x + (list.w - w) / 2.0).round(), y, w, h))
    }

    pub(super) fn draw_unavailable<B: TextBackend>(&self, g: &mut Gfx<B>, th: &Theme, list: Rect, e: &FsError) {
        let title = match e.kind {
            _ if e.code == crate::archive::PASSWORD_CODE => S::ErrorsFsTitleEncrypted,
            FsErrorKind::NotFound => S::ErrorsFsTitleNotFound,
            FsErrorKind::AccessDenied => S::ErrorsFsTitleAccessDenied,
            FsErrorKind::NotADirectory => S::ErrorsFsTitleNotADirectory,
            FsErrorKind::Unavailable => S::ErrorsFsTitleUnavailable,
            FsErrorKind::Other => S::ErrorsFsTitleOther,
            FsErrorKind::NoMedia => S::ErrorsFsTitleNoMedia,
        }
        .t();
        let error = e.to_string();
        let error = crate::i18n::localize(&error);
        let detail = if e.kind == FsErrorKind::NoMedia { crate::tr!(S::ErrorsFsInsertMedia, error = error) } else { error.into_owned() };
        let (big, small) = (self.content_font(16.0), self.content_font(13.0));
        let refresh = self.listing_refresh_rect();
        let y = list.y + self.cs(48.0);
        let y = refresh.map_or(y, |r| y.min(r.y - self.cs(96.0)));
        centered(g, Rect::new(list.x, y, list.w, self.cs(32.0)), G_WARNING, self.content_icons(24.0), th.error);
        for (k, (text, font, color)) in [(title, big, th.text), (detail.as_str(), small, th.text_dim)].into_iter().enumerate() {
            let y = y + self.cs(56.0 + 24.0 * k as f32);
            if k == 1 && e.code == crate::listing::NO_NETWORK_BROWSER_CODE {
                let y = refresh.map_or(y, |r| r.bottom() + self.cs(20.0));
                self.draw_network_notice(g, Rect { y, ..list }, text, font, color);
            } else {
                let w = g.measure(text, font).min(list.w);
                g.text(list.x + (list.w - w) / 2.0, y, text, font, color, list.w);
            }
        }
        self.draw_eject(g, th);
        self.draw_grant(g, th);
        if let Some(r) = refresh {
            let fill = if self.pressed == Hit::ListingRefresh || self.hover == Hit::ListingRefresh { th.button_pressed } else { th.button_hover };
            g.dl.round_rect(r, fill, self.s(4.0));
            g.dl.outline(r, th.input_border, self.s(4.0), 1.0);
            centered(g, r, S::MenuRefresh.t(), self.ui_font(13.0), th.text);
        }
    }

    pub(super) fn draw_checkbox<B: TextBackend>(&self, g: &mut Gfx<B>, th: &Theme, r: Rect, on: bool) {
        if on {
            g.dl.round_rect(r, th.accent, self.cs(3.0));
            g.dl.check(r, crate::theme::ink_on(th.accent));
        } else {
            g.dl.outline(r, th.text_dim, self.cs(3.0), self.cs(1.0).max(1.0));
        }
    }

    pub(super) fn toggle_row(&mut self, row: usize) {
        let Some(v) = &mut self.tab_mut().view else { return };
        let Some(&i) = v.rows().get(row) else { return };
        let on = !v.is_selected(i);
        v.set_selected(i, on);
        v.focus = Some(i);
        v.anchor = Some(i);
        self.dirty = true;
    }

    pub(super) fn arm_timer(&mut self, now: Instant, at: Instant) {
        if self.timer_at.is_some_and(|t| t > now && t <= at) {
            return;
        }
        self.timer_at = Some(at);
        self.effects.push(Effect::Timer(at.saturating_duration_since(now)));
    }

    pub(super) fn hover_pick(&mut self, h: Hit, now: Instant) {
        if !self.prefs.hover_select {
            return;
        }
        let quiet = self.active && self.drag == Drag::None && self.pressed == Hit::None && !self.mods.ctrl && !self.mods.shift && self.ops_idle();
        let t = self.tab();
        let idx = match h {
            Hit::Row(r) if quiet => t.view.as_ref().and_then(|v| v.rows().get(r).copied()),
            _ => None,
        };
        let tab = t.id;
        match idx {
            Some(i) if self.details.pick.as_ref().is_some_and(|p| p.tab == tab && p.idx == i) => {}
            Some(i) => {
                self.details.pick = Some(Pick { tab, idx: i, at: Some(now + HOVER_SELECT) });
                self.arm_timer(now, now + HOVER_SELECT);
            }
            None => self.details.pick = None,
        }
    }

    pub(super) fn hover_timer(&mut self, now: Instant) {
        let Some(p) = &mut self.details.pick else { return };
        let Some(at) = p.at else { return };
        if now + TIMER_SLACK < at {
            return self.arm_timer(now, at);
        }
        p.at = None;
        let (tab, idx) = (p.tab, p.idx);
        let hovered = match self.hover {
            Hit::Row(r) => self.tab().view.as_ref().and_then(|v| v.rows().get(r).copied()),
            _ => None,
        };
        if self.tab().id != tab || hovered != Some(idx) {
            return;
        }
        if let Some(v) = &mut self.tab_mut().view {
            v.clear_selection();
            v.set_selected(idx, true);
            v.focus = Some(idx);
            v.anchor = Some(idx);
        }
        self.dirty = true;
    }

    pub(super) fn touch_pan_list(&mut self, dx: f32, dy: f32) -> (bool, bool) {
        let across = self.layout.flow.across;
        let (along, max) = (if across { dx } else { dy }, self.max_scroll());
        let t = self.tab_mut();
        let to = (t.scroll - along).clamp(0.0, max);
        let moved = to != t.scroll;
        (t.scroll, t.scroll_target) = (to, to);
        if across {
            (moved, false)
        } else {
            (false, moved)
        }
    }

    pub(super) fn end_autoscroll(&mut self) {
        if self.details.autoscroll.take().is_some() {
            self.set_cursor(CursorIcon::Default);
        }
    }

    pub(super) fn autoscrolling(&self) -> bool {
        self.details.autoscroll.is_some()
    }

    pub(super) fn autoscroll_down(&mut self, h: Hit, along: f32, button: MouseButton) -> bool {
        if self.details.autoscroll.is_some() {
            self.end_autoscroll();
            self.details.swallow = Some(button);
            return true;
        }
        if button != MouseButton::Middle || !matches!(h, Hit::Row(_) | Hit::ListEmpty | Hit::Group(_)) {
            return false;
        }
        self.details.middle_on_empty = h == Hit::ListEmpty;
        self.details.autoscroll = Some(Autoscroll { anchor: along, y: along, moved: false });
        self.set_cursor(CursorIcon::Scroll);
        true
    }

    pub(super) fn autoscroll_move(&mut self, along: f32) -> bool {
        let dead = self.s(AUTOSCROLL_DEAD);
        let Some(a) = &mut self.details.autoscroll else { return false };
        a.y = along;
        a.moved |= (along - a.anchor).abs() > dead;
        self.dirty = true;
        true
    }

    pub(super) fn autoscroll_up(&mut self, x: f32, y: f32, button: MouseButton) -> bool {
        if self.details.swallow == Some(button) {
            self.details.swallow = None;
            return true;
        }
        if button == MouseButton::Middle && self.details.autoscroll.as_ref().is_some_and(|a| a.moved) {
            self.end_autoscroll();
            return true;
        }
        if button == MouseButton::Middle && std::mem::take(&mut self.details.middle_on_empty) && self.details.autoscroll.is_some() {
            self.end_autoscroll();
            self.details.middle_at = Some((x, y));
            self.quick_commands();
            return true;
        }
        self.details.autoscroll.is_some()
    }

    pub(super) fn autoscroll_step(&mut self, dt: f32) -> bool {
        let dead = self.s(AUTOSCROLL_DEAD);
        let Some(a) = &self.details.autoscroll else { return false };
        let off = a.y - a.anchor;
        if off.abs() <= dead {
            return false;
        }
        let max = self.max_scroll();
        let t = self.tab_mut();
        let was = t.scroll;
        t.scroll = (t.scroll + (off - dead * off.signum()) * AUTOSCROLL_RATE * dt).clamp(0.0, max);
        t.scroll_target = t.scroll;
        t.scroll != was || dt == 0.0
    }
}

#[cfg(test)]
#[path = "../../test/ui/details.rs"]
mod tests;
